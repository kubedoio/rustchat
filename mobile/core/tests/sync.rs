use rustchat_lite_core::events::MAX_WS_FRAME_BYTES;
use rustchat_lite_core::session::{AccountNamespace, ServerOrigin};
use rustchat_lite_core::sync::*;
use rustchat_lite_core::{normalize_mm_id, CoreError};
use serde_json::{from_str, to_string, Value};
use SyncEffect as Ef;
use SyncPhase as Ph;
const RAW: &str = include_str!("fixtures/v062_real.json");
const CID1: &str = "29dcc059-0ab7-4e27-8a45-a0fe14684021";
const CID2: &str = "49ecc059-0ab7-4e27-8a45-a0fe14684022";
const UID_A: &str = "ybndrfg8ejkmcpqxot1uwisza3";
const UID_B: &str = "11111111111111111111111111";
#[rustfmt::skip] const REASONS: [&str; 6] = ["hub_lagged", "queue_full", "durable_watermark_behind", "durable_gap_truncated", "session_expired", "unknown_future"];
#[rustfmt::skip] const AUTH_CODES: [u16; 4] = [1008, 4001, 4002, 4003];
#[rustfmt::skip] const BG_CODES: [u16; 5] = [1000, 1001, 1006, 1012, 1013];
#[rustfmt::skip] fn engine(u: &str) -> SyncEngine { SyncEngine::new(ServerOrigin::parse("https://chat.example.com", false).unwrap(), u).unwrap() }
#[rustfmt::skip] fn h(cid: &str, seq: i64) -> Vec<u8> { format!("{{\"event\":\"hello\",\"seq\":{seq},\"data\":{{\"connection_id\":\"{cid}\",\"server_version\":\"0.6.2\"}}}}").into_bytes() }
#[rustfmt::skip] fn fx(key: &str, seq: i64) -> Vec<u8> { let mut v: Value = from_str(RAW).unwrap(); let mut f = v[key].take(); f["seq"] = seq.into(); to_string(&f).unwrap().into_bytes() }
#[rustfmt::skip] fn rs(r: &str) -> Vec<u8> { format!("{{\"event\":\"resync_required\",\"data\":{{\"reason\":\"{r}\",\"connection_id\":\"{CID2}\"}}}}").into_bytes() }
#[rustfmt::skip] fn feed(e: &mut SyncEngine, b: &[u8]) -> Vec<Ef> { e.on_ws_frame(b).unwrap() }
#[rustfmt::skip] fn refrs(eff: &[Ef]) -> usize { eff.iter().filter(|e| matches!(e, Ef::RefreshSnapshot)).count() }
#[rustfmt::skip] fn evs(eff: &[Ef]) -> usize { eff.iter().filter(|e| matches!(e, Ef::Event(_))).count() }
#[rustfmt::skip] fn ep_of(eff: &[Ef]) -> u64 { match eff { [Ef::ScheduleReconnect { epoch, .. }] => *epoch, _ => panic!("expected schedule") } }
#[rustfmt::skip] fn uuid(i: usize) -> String { format!("00000000-0000-4000-8000-{i:012}") }
#[rustfmt::skip]
#[test]
fn hello_dedup_gap_resume_replace_and_frames() {
    let mut e = engine(UID_A); assert_eq!(e.phase(), Ph::Idle); assert_eq!(e.start(), vec![Ef::Connect]);
    assert_eq!((e.phase(), e.cursor_seq(), e.connect_path().as_str()), (Ph::Connecting, 0, "/api/v4/websocket")); assert!(matches!(feed(&mut e, &h(CID1, 0)).as_slice(), [Ef::Event(_)]) && e.phase() == Ph::Connected);
    assert_eq!(evs(&feed(&mut e, &fx("ws_posted", 1))), 1); assert!(feed(&mut e, &fx("ws_posted", 1)).is_empty() && feed(&mut e, &fx("ws_posted", 0)).is_empty() && e.cursor_seq() == 1);
    let gap = feed(&mut e, &fx("ws_posted", 5)); assert_eq!((refrs(&gap), evs(&gap), e.cursor_seq(), e.snapshot_in_flight()), (1, 1, 5, true), "gap refreshes AND delivers");
    for s in 6..1006 { assert_eq!(evs(&feed(&mut e, &fx("ws_posted", s))), 1); } assert!(e.on_snapshot_complete().is_empty() && !e.snapshot_in_flight(), "contiguous traffic during fetch must NOT dirty");
    assert_eq!((refrs(&feed(&mut e, &rs("queue_full"))), refrs(&feed(&mut e, &rs("queue_full")))), (1, 0)); assert_eq!(e.on_snapshot_complete(), vec![Ef::RefreshSnapshot]); assert!(e.snapshot_in_flight(), "M26 follow-up in-flight"); assert!(e.on_snapshot_complete().is_empty() && !e.snapshot_in_flight());
    feed(&mut e, &fx("ws_posted", 1010)); assert!(e.snapshot_in_flight()); let path = e.connect_path(); assert!(path.contains("connection_id=29dcc059-0ab7-4e27-8a45-a0fe14684021&sequence_number=1010") && !path.contains("token") && !path.contains("Bearer"));
    let ep_g = ep_of(&e.on_closed(1006)); assert!(!e.snapshot_in_flight(), "close clears snapshot_in_flight"); assert_eq!(e.on_reconnect_timer(ep_g), vec![Ef::Connect]); assert_eq!(e.phase(), Ph::Connecting);
    let owed = feed(&mut e, &h(CID1, 1010)); assert_eq!(refrs(&owed), 1, "interrupted refresh re-emitted on hello"); assert!(e.snapshot_in_flight()); assert!(e.on_snapshot_complete().is_empty() && !e.snapshot_in_flight()); let mut c = engine(UID_A); c.start(); feed(&mut c, &h(CID1, 20)); let cep = ep_of(&c.on_closed(1006)); assert_eq!(c.on_reconnect_timer(cep), vec![Ef::Connect]); assert_eq!(c.phase(), Ph::Connecting); assert!(feed(&mut c, &fx("ws_posted", 21)).is_empty() && c.cursor_seq() == 20, "pre-hello business frame dropped"); assert!(matches!(feed(&mut c, &h(CID1, 20)).as_slice(), [Ef::Event(_)]) && evs(&feed(&mut c, &fx("ws_posted", 21))) == 1);
    let replaced = feed(&mut e, &h(CID2, 0)); assert_eq!((refrs(&replaced), e.cursor_seq(), e.cursor_connection_id()), (1, 0, Some(CID2)), "changed cid resets cursor");
    feed(&mut e, &fx("ws_posted", 4)); feed(&mut e, &h(CID2, 2)); assert_eq!(e.cursor_seq(), 2);
    assert_eq!(evs(&feed(&mut e, b"{\"event\":\"typing\"}")), 1);
    let pu = format!("{{\"event\":\"post_unread\",\"seq\":1,\"data\":{{\"channel_id\":\"{UID_B}\",\"post_id\":\"{UID_A}\",\"msg_count\":1,\"mention_count\":0}}}}");
    let sc = format!("{{\"event\":\"status_change\",\"seq\":1,\"data\":{{\"user_id\":\"{UID_A}\",\"status\":\"online\"}}}}");
    for b in [fx("ws_post_edited", 1), fx("ws_post_deleted", 1), fx("ws_channel_viewed", 1), pu.into_bytes(), sc.into_bytes()] { let mut x = engine(UID_A); x.start(); feed(&mut x, &h(CID1, 0)); assert_eq!(evs(&feed(&mut x, &b)), 1); assert!(feed(&mut x, &b).is_empty()); }
    let bads: Vec<Vec<u8>> = vec![vec![], b"{".to_vec(), b"{\"event\":\"hello\",\"seq\":-1}".to_vec(), h("bad id &x=1", 9), b"{\"event\":\"channel_viewed\",\"seq\":9,\"data\":{\"channel_id\":\"!\"}}".to_vec(), vec![b'x'; MAX_WS_FRAME_BYTES + 1]];
    let mut m = engine(UID_A); m.start(); feed(&mut m, &h(CID1, 0)); feed(&mut m, &fx("ws_posted", 3));
    for b in &bads { assert!(feed(&mut m, b).is_empty(), "bad/oversize frame non-fatal"); }
    assert_eq!((m.cursor_seq(), m.phase()), (3, Ph::Connected)); assert_eq!(evs(&feed(&mut m, &fx("ws_posted", 4))), 1); for bc in ["x&foo=bar", "a#b"] { let mut c = engine(UID_A); c.start(); assert_eq!(evs(&feed(&mut c, &h(bc, 1))), 1); assert_eq!(c.cursor_connection_id(), Some(bc)); assert_eq!(c.connect_path(), "/api/v4/websocket", "M16 unsafe cid query injection blocked"); }
}
#[rustfmt::skip]
#[test]
fn resync_lifecycle_isolation_and_auth_terminal() {
    for r in REASONS { let mut e = engine(UID_A); e.start(); feed(&mut e, &h(CID1, 5));
        assert_eq!(refrs(&feed(&mut e, &rs(r))), 1); assert!(e.snapshot_in_flight() && !e.needs_reauth() && e.cursor_seq() == 5, "resync keeps cursor/no reauth: {r}");
        assert_eq!(refrs(&feed(&mut e, &rs(r))), 0, "coalesced while in flight"); assert_eq!(e.on_snapshot_complete(), vec![Ef::RefreshSnapshot]);
        assert!(e.on_snapshot_complete().is_empty() && !e.needs_reauth()); assert_eq!(evs(&feed(&mut e, &fx("ws_posted", 6))), 1);
        let mut r2 = engine(UID_A); r2.start(); feed(&mut r2, &h(CID1, 9)); assert_eq!(refrs(&feed(&mut r2, &rs(r))), 1); let hb = feed(&mut r2, &h(CID2, 0)); assert_eq!((refrs(&hb), r2.cursor_seq(), r2.cursor_connection_id()), (0, 0, Some(CID2)), "resync->hello(new cid) coalesces refresh and resets cursor"); }
    let mut e = engine(UID_A); e.start(); feed(&mut e, &h(CID1, 3)); assert_eq!(evs(&feed(&mut e, &fx("ws_posted", 4))), 1); let old_ep = ep_of(&e.on_closed(1006));
    assert!(e.on_closed(1006).is_empty() && e.on_closed(1012).is_empty() && e.attempt() == 1, "dup close burns no budget"); assert!(feed(&mut e, &fx("ws_posted", 5)).is_empty() && e.cursor_seq() == 4, "stale post-close frame dropped");
    assert_eq!(e.phase(), Ph::Idle); assert!(e.on_reconnect_timer(old_ep.wrapping_add(1)).is_empty()); assert_eq!(e.set_foreground(false), vec![Ef::Disconnect]); assert_eq!(e.phase(), Ph::Paused);
    assert!(e.on_reconnect_timer(old_ep).is_empty() && e.on_closed(1012).is_empty() && e.on_abnormal_disconnect().is_empty() && feed(&mut e, &fx("ws_posted", 9)).is_empty(), "bg ignored");
    assert_eq!(e.set_foreground(true), vec![Ef::Connect]); assert!(e.connect_path().contains("sequence_number=4") && e.connect_path().contains("connection_id="));
    assert!(e.on_reconnect_timer(old_ep).is_empty()); assert_eq!(refrs(&feed(&mut e, &rs("queue_full"))), 1, "resync before hello in Connecting"); assert!(e.snapshot_in_flight());
    feed(&mut e, &h(CID1, 3)); let ep2 = ep_of(&e.on_closed(1006)); assert_eq!(e.stop(), vec![Ef::Disconnect]);
    let att = e.attempt(); assert!(e.on_reconnect_timer(ep2).is_empty() && e.retry_now().is_empty()); e.set_foreground(false); assert_eq!(e.set_foreground(true), vec![]); assert_eq!(e.on_closed(1006), vec![]); assert!(e.phase() == Ph::Stopped && e.attempt() == att);
    assert_eq!(e.start(), vec![Ef::Connect]); assert_eq!(e.reset(), vec![Ef::Disconnect]); assert!(!e.snapshot_in_flight()); assert_eq!((e.cursor_seq(), e.cursor_connection_id()), (0, None));
    let b = engine(UID_B); e.start(); feed(&mut e, &h(CID1, 0)); feed(&mut e, &fx("ws_posted", 9));
    assert_eq!((e.cursor_seq(), b.cursor_seq()), (9, 0)); assert_ne!(e.namespace().storage_key(), b.namespace().storage_key());
    assert_ne!(b.namespace().user_id(), e.namespace().user_id()); assert_eq!(e.namespace(), &AccountNamespace::new(&ServerOrigin::parse("https://chat.example.com", false).unwrap(), UID_A).unwrap());
    assert!(SyncEngine::new(ServerOrigin::parse("https://chat.example.com", false).unwrap(), "bad-user").is_err());
    for code in AUTH_CODES { let mut a = engine(UID_A); a.start(); feed(&mut a, &h(CID1, 7)); assert_eq!(a.on_closed(code), vec![Ef::AuthRequired]);
        assert!(a.needs_reauth() && a.phase() == Ph::TerminalAuth && a.cursor_seq() == 0 && a.cursor_connection_id().is_none());
        assert!(a.on_reconnect_timer(u64::MAX).is_empty() && a.retry_now().is_empty() && a.set_foreground(false).is_empty());
        assert_eq!(a.set_foreground(true), vec![Ef::AuthRequired]); assert_eq!(a.start(), vec![Ef::AuthRequired]); assert!(feed(&mut a, &fx("ws_posted", 8)).is_empty()); }
    let mut u = engine(UID_A); u.start(); assert_eq!(u.on_unauthorized(), vec![Ef::AuthRequired]); assert!(u.needs_reauth());
}
#[rustfmt::skip]
#[test]
fn backoff_bounds_and_outbox_idempotency() {
    assert_eq!((backoff_delay_ms(0, 0), backoff_delay_ms(0, 500), backoff_delay_ms(0, 1000)), (250, 500, 750));
    assert_eq!((backoff_delay_ms(0, u32::MAX), backoff_delay_ms(1, 0), backoff_delay_ms(1, 1000)), (750, 500, 1500));
    assert_eq!((backoff_delay_ms(10, 0), backoff_delay_ms(u32::MAX, 1000)), (15_000, 45_000));
    for code in BG_CODES { let mut e = engine(UID_A);
        for n in 1..=MAX_RECONNECT_ATTEMPTS { let eff = e.on_closed(code); let [Ef::ScheduleReconnect { delay_ms, epoch }] = eff.as_slice() else { panic!() };
            assert!((250..=45_000).contains(delay_ms) && e.attempt() == n && !e.needs_reauth()); assert_eq!(e.on_reconnect_timer(*epoch), vec![Ef::Connect]); }
        assert!(e.on_closed(code).is_empty() && e.phase() == Ph::Idle && e.on_reconnect_timer(u64::MAX).is_empty(), "stops at cap");
        assert_eq!(e.retry_now(), vec![Ef::Connect]); e.set_foreground(false); assert_eq!(e.set_foreground(true), vec![Ef::Connect]); }
    for ok in ["6f0b8c2d-1111-4222-8333-444455556666", "user:123-abc"] { assert!(validate_client_msg_id(ok).is_ok()); } for bad in ["", "a b", "a\nb", "k=1&v=2", "ü"] { assert!(validate_client_msg_id(bad).is_err()); }
    assert_eq!(validate_client_msg_id(&"x".repeat(65)), Err(CoreError::InputTooLarge { actual: 65, max: 64 }));
    let mut t = OutboxTracker::new(); assert_eq!(t.begin_send(CID1, "hi", "", "k1"), Ok(true)); assert_eq!(t.begin_send(CID1, "hi", "", "k1"), Ok(false));
    assert!(t.begin_send(CID1, "other", "", "k1").is_err() && t.begin_send("bad-ch", "hi", "", "k2").is_err());
    assert!(t.mark_ambiguous("k1") && t.retry_key("k1").as_deref() == Some("k1")); t.complete("k1", UID_A).unwrap(); assert!(!t.is_pending("k1") && t.retry_key("k1").is_none() && t.is_completed_post(UID_A) && t.post_id_for("k1").is_some_and(|p| p == normalize_mm_id(UID_A).unwrap()));
    assert_eq!(t.begin_send(CID1, "hi", "", "k1"), Ok(true)); assert!(t.abandon("k1") && !t.abandon("k1") && !t.is_pending("k1") && t.retry_key("k1").is_none() && t.is_completed_post(UID_A) && t.post_id_for("k1").is_some());
    let mut full = OutboxTracker::new(); for i in 0..MAX_PENDING_SENDS { assert_eq!(full.begin_send(CID1, "m", "", &format!("k{i}")), Ok(true)); }
    assert_eq!(full.pending_len(), MAX_PENDING_SENDS); assert!(matches!(full.begin_send(CID1, "m", "", "overflow"), Err(CoreError::InputTooLarge { .. })));
    let mut many = OutboxTracker::new(); for i in 0..(MAX_COMPLETED_SENDS + 20) { many.complete(&format!("ck{i}"), &uuid(i)).unwrap(); }
    assert!(many.post_id_for("ck0").is_none() && many.post_id_for(&format!("ck{}", MAX_COMPLETED_SENDS + 19)).is_some());
    let c20 = normalize_mm_id(&uuid(20)).unwrap(); assert!(many.is_completed_post(&uuid(20)) && !many.is_completed_post("bad") && many.post_id_for("ck20") == Some(c20.as_str()));
    t.clear(); assert!(!t.is_completed_post(UID_A));
}
#[rustfmt::skip]
#[test]
fn seeded_random_25k_ops_preserve_invariants() {
    let mut s = 0x9e3779b97f4a7c15u64; let mut rng = || { s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (s >> 32) as u32 };
    let mut corpus: Vec<Vec<u8>> = vec![h(CID1, 0), h(CID1, 4), h(CID2, 0), fx("ws_post_edited", 3), fx("ws_channel_viewed", 7), fx("ws_typing", 8), rs("session_expired"), rs("queue_full"), b"{".to_vec(), b"[]".to_vec()];
    corpus.extend([0, 1, 2, 3, 6, 10, 1].into_iter().map(|s| fx("ws_posted", s)));
    let (mut e0, mut e1) = (engine(UID_A), engine(UID_B)); e0.start(); e1.start();
    let es = [&mut e0, &mut e1]; let mut ts = [OutboxTracker::new(), OutboxTracker::new()]; let (mut ep, mut live, mut dead) = ([0u64; 2], [false; 2], [false; 2]);
    for step in 0..25_000u32 { let i = (rng() % 2) as usize; let open = es[i].snapshot_in_flight(); let op = rng() % 14;
        let eff = match op {
            0 => es[i].set_foreground(rng() % 2 == 0), 1 => es[i].start(), 2 => es[i].stop(), 3 => es[i].retry_now(),
            4 => es[i].on_closed(BG_CODES[(rng() % 5) as usize]), 5 => es[i].on_closed(AUTH_CODES[(rng() % 4) as usize]),
            6 => es[i].on_reconnect_timer(if rng() % 2 == 0 { ep[i] } else { rng() as u64 }), 7 => feed(es[i], &corpus[(rng() as usize) % corpus.len()]),
            8 => es[i].on_snapshot_complete(), 9 => es[i].on_unauthorized(), 12 => es[i].reset(),
            10 => { let _ = ts[i].begin_send(CID1, "m", "", &format!("k{}", rng() % 70)); vec![] }, 11 => { ts[i].complete(&format!("k{}", rng() % 40), UID_A).unwrap(); vec![] }
            _ => feed(es[i], &fx("ws_posted", (rng() % 20) as i64)) };
        for x in &eff { if let Ef::ScheduleReconnect { epoch, .. } = x { ep[i] = *epoch; } }
        if open && !es[i].snapshot_in_flight() || (op == 8 && open) { live[i] = false; } for x in &eff { if *x == Ef::RefreshSnapshot { assert!(!live[i], "dup outstanding refresh step {step}"); live[i] = true; } }
        assert!(es[i].cursor_seq() >= 0 && eff.len() <= 2 && es[i].attempt() <= MAX_RECONNECT_ATTEMPTS && es[i].snapshot_in_flight() == live[i], "invariants step {step}");
        for x in &eff { if matches!(x, Ef::Connect | Ef::ScheduleReconnect { .. }) { assert!(!matches!(es[i].phase(), Ph::Paused | Ph::Stopped | Ph::TerminalAuth) && !es[i].needs_reauth(), "no bg/auth retry {step}"); } }
        assert!(!dead[i] || (es[i].needs_reauth() && es[i].cursor_seq() == 0)); if es[i].needs_reauth() { dead[i] = true; assert!(es[i].cursor_connection_id().is_none()); }
        assert!(ts[i].pending_len() <= MAX_PENDING_SENDS); }
}
