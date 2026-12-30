use rustchat_lite_ffi::{session_sync_ffi::*, FfiError};
use serde_json::Value;

#[rustfmt::skip]
fn fixture() -> Value { serde_json::from_str(include_str!("../../core/tests/fixtures/v062_real.json")).unwrap() }
#[rustfmt::skip]
fn frame(v: &Value) -> Vec<u8> { serde_json::to_vec(v).unwrap() }
const UID: &str = "Q5OZSCCP1JYOTK5SG8IZAC69CC";
const CH: &str = "huoo8q3h13ntfy8shhtm5amtwo";
const PID: &str = "iddhcze66pfjdc5mhxme55mwnr";

#[test]
#[rustfmt::skip]
fn origin_and_session_lifecycle_and_hostile_inputs() {
    assert_eq!(canonical_server_origin("HTTPS://Example.COM:443/".into(), false).unwrap(), "https://example.com"); assert_eq!(canonical_server_origin("http://10.0.2.2:18065".into(), true).unwrap(), "http://10.0.2.2:18065"); assert!(canonical_server_origin("http://10.0.2.2:18065".into(), false).is_err()); assert!(canonical_server_origin("http://localhost".into(), false).is_err() && canonical_server_origin("http://example.com".into(), true).is_err());
    for bad in ["", "ftp://example.com", "https://user@example.com", "https://example.com/api", " https://example.com"] {
        assert!(canonical_server_origin(bad.into(), true).is_err(), "{bad}");
    }
    for (c, expected) in [(1008, true), (4001, true), (4002, true), (4003, true), (1000, false), (1001, false), (1013, false), (1006, false)] { assert_eq!(is_terminal_ws_close(c), expected, "{c}"); }
    let s = FfiSessionMachine::new(); assert!(!is_terminal_ws_close(-1) && !is_terminal_ws_close(i64::MIN) && !is_terminal_ws_close(70000)); assert_eq!(s.snapshot().phase, "signed_out"); let a1 = s.begin_login("https://Example.com".into(), false).unwrap();
    let a2 = s.begin_login("https://example.com".into(), false).unwrap(); assert_eq!((a1, a2), (1, 2)); assert!(s.complete_login(a1, UID.into()).is_err() && !s.cancel_login(a1));
    let ns = s.complete_login(a2, UID.into()).unwrap(); assert_eq!((ns.user_id.as_str(), ns.origin.as_str()), ("q5ozsccp1jyotk5sg8izac69cc", "https://example.com"));
    let snap = s.snapshot(); assert_eq!(snap.phase, "active"); assert!(s.is_generation_current(snap.generation) && !s.is_generation_current(snap.generation - 1));
    assert!(!s.is_generation_current(i64::MIN) && !s.is_generation_current(-1)); assert!(s.on_terminal_close(1006).is_none() && s.on_terminal_close(70000).is_none() && s.on_terminal_close(i64::MIN).is_none());
    let inv = s.on_terminal_close(4001).unwrap(); assert!(inv.applied && inv.had_active_session);
    assert_eq!(s.snapshot().phase, "signed_out"); assert!(!s.is_generation_current(snap.generation)); let l0 = s.logout(false);
    assert!(l0.local_cleared && !l0.server_revocation_confirmed && s.logout(true).server_revocation_confirmed); s.restore_verified("https://example.com".into(), UID.into(), false).unwrap(); assert_eq!(s.snapshot().phase, "active");
    let un = s.on_unauthorized(); assert!(un.applied && un.had_active_session && s.snapshot().phase == "signed_out");
    assert!(s.complete_login(-1, UID.into()).is_err() && s.complete_login(i64::MIN, UID.into()).is_err()); assert!(!s.cancel_login(i64::MIN) && !s.cancel_login(-1));
    assert!(s.begin_login("not an origin".into(), true).is_err() && s.restore_verified("http://example.com".into(), UID.into(), true).is_err());
    assert!(!is_terminal_ws_close(69537) && !is_terminal_ws_close(66544) && !s.on_unauthorized().had_active_session && s.begin_login("http://10.0.2.2:18065".into(), false).is_err() && s.restore_verified("http://10.0.2.2:18065".into(), UID.into(), false).is_err());
    { let ab = s.begin_login("https://Example.com".into(), true).unwrap(); let asnap = s.snapshot(); assert!(asnap.phase == "authenticating" && asnap.pending_attempt == Some(ab)); s.complete_login(ab, UID.into()).unwrap(); assert_eq!(s.snapshot().origin.as_deref(), Some("https://example.com")); }
}

#[test]
#[rustfmt::skip]
fn sync_engine_batches_dedup_and_terminal_auth() {
    let e = FfiSyncEngine::new("http://10.0.2.2:18065".into(), UID.into(), true).unwrap();
    assert!(e.namespace_storage_key().starts_with("lite:v1:http://10.0.2.2:18065|") && e.namespace_user_id() == "q5ozsccp1jyotk5sg8izac69cc");
    assert_eq!(e.phase(), "idle"); let b = e.start(); assert!(b.effects.iter().any(|x| x.kind == "connect") && b.events.is_empty() && e.phase() == "connecting");
    let f = fixture();
    e.on_ws_frame(frame(&f["ws_hello"])).unwrap(); assert_eq!(e.phase(), "connected");
    let posted = e.on_ws_frame(frame(&f["ws_posted"])).unwrap();
    assert_eq!((posted.events.len(), posted.events[0].kind.as_str()), (1, "posted"));
    assert_eq!(posted.events[0].post.as_ref().map(|p| p.id.as_str()), Some(PID));
    assert!(e.on_ws_frame(frame(&f["ws_posted"])).unwrap().events.is_empty() && e.connect_path().contains("connection_id=") && e.snapshot_in_flight()); e.on_snapshot_complete(); assert!(!e.snapshot_in_flight());
    assert!(e.set_foreground(false).effects.iter().any(|x| x.kind == "disconnect") && e.on_closed(1006).effects.iter().all(|x| x.kind != "schedule_reconnect"));
    assert!(e.set_foreground(true).effects.iter().any(|x| x.kind == "connect") && e.on_closed(1006).effects.iter().any(|x| x.kind == "schedule_reconnect"));
    assert!(e.on_reconnect_timer(-1).effects.is_empty()); let stop = e.stop();
    assert!(stop.effects.iter().any(|x| x.kind == "disconnect") && e.phase() == "stopped");
    assert!(e.start().effects.iter().any(|x| x.kind == "connect")); let auth = e.on_closed(4002);
    assert!(e.needs_reauth() && e.phase() == "terminal_auth" && auth.effects.iter().map(|x| x.kind.as_str()).collect::<Vec<_>>() == ["auth_required"]);
    assert!(e.on_ws_frame(frame(&f["ws_posted"])).unwrap().events.is_empty() && e.start().effects.iter().any(|x| x.kind == "auth_required") && e.invalidate_auth().effects[0].kind == "auth_required");
    assert!(e.reset().effects.iter().any(|x| x.kind == "disconnect") && FfiSyncEngine::new("http://example.com".into(), UID.into(), true).is_err() && FfiSyncEngine::new("https://example.com".into(), "bad id!".into(), false).is_err());
    assert_eq!((sync_backoff_delay_ms(0, 0), sync_backoff_delay_ms(-5, -5)), (250, 250));
    assert_eq!(sync_backoff_delay_ms(i64::MAX, i64::MAX), 45_000);
    for a in [-10, 0, 3, 100, i64::MIN, i64::MAX] { for j in [-1, 0, 500, 5000, i64::MAX] { let d = sync_backoff_delay_ms(a, j); assert!((250..=45_000).contains(&d)); } }
    assert_eq!(validate_client_message_id("123e4567-e89b-12d3-a456-426614174000".into()).unwrap(), "123e4567-e89b-12d3-a456-426614174000");
    assert!(validate_client_message_id(format!("{}:b", "a".repeat(62))).is_ok());
    for bad in ["a".repeat(65), "has space".into(), "".into(), "slash/id".into()] { assert!(validate_client_message_id(bad).is_err()); }
    assert!(e.on_closed(i64::MAX).effects.iter().all(|x| x.kind != "schedule_reconnect") || !e.needs_reauth());
    assert!(posted.effects.iter().any(|x| x.kind == "refresh_snapshot") && FfiSyncEngine::new("http://10.0.2.2:18065".into(), UID.into(), false).is_err());
    { let g = FfiSyncEngine::new("http://10.0.2.2:18065".into(), UID.into(), true).unwrap(); g.set_foreground(false); assert_eq!(g.phase(), "paused"); g.set_foreground(true); let r = g.on_closed(1006); let sc = r.effects.iter().find(|x| x.kind == "schedule_reconnect").unwrap(); assert!(sc.delay_ms.is_some() && sc.epoch.is_some()); assert!(g.on_reconnect_timer(sc.epoch.unwrap()).effects.iter().any(|x| x.kind == "connect")); }
    { let g = FfiSyncEngine::new("http://10.0.2.2:18065".into(), UID.into(), true).unwrap(); let neg = g.on_closed(-1); assert_eq!(neg.effects.iter().map(|x| x.kind.as_str()).collect::<Vec<_>>(), ["schedule_reconnect"]); assert!(!g.needs_reauth()); let pos = g.on_closed(4001); assert_eq!(pos.effects.iter().map(|x| x.kind.as_str()).collect::<Vec<_>>(), ["auth_required"]); assert!(g.needs_reauth()); }
}

#[test]
#[rustfmt::skip]
fn outbox_tracker_and_fuzz_smoke() {
    let o = FfiOutboxTracker::new(); assert_eq!(o.begin_send(CH.into(), "hi".into(), "".into(), "k1".into()), Ok(true));
    assert_eq!(o.begin_send(CH.into(), "hi".into(), "".into(), "k1".into()), Ok(false)); assert_eq!(o.begin_send(CH.into(), "other".into(), "".into(), "k1".into()), Err(FfiError::InvalidInput));
    assert!(o.is_pending("k1".into()) && o.pending_len() == 1 && o.mark_ambiguous("k1".into()));
    assert_eq!(o.retry_key("k1".into()), Some("k1".into())); o.complete("k1".into(), PID.into()).unwrap();
    assert_eq!(o.begin_send(CH.into(), "hi".into(), "".into(), "k-ab".into()), Ok(true)); assert!(o.abandon("k-ab".into()) && !o.abandon("k-ab".into()) && !o.is_pending("k-ab".into()) && o.is_completed_post(PID.into()));
    assert!(o.is_completed_post(PID.into()) && o.pending_len() == 0 && o.post_id_for("k1".into()).as_deref() == Some(PID)); for i in 0..64 { assert_eq!(o.begin_send(CH.into(), format!("m{i}"), "".into(), format!("key{i}")), Ok(true)); }
    assert_eq!(o.begin_send(CH.into(), "over".into(), "".into(), "key64".into()), Err(FfiError::InputTooLarge)); o.clear(); assert_eq!(o.pending_len(), 0);
    // Deterministic LCG fuzz smoke across exported objects/functions (>10,000 calls).
    let s = FfiSessionMachine::new(); assert!(!is_terminal_ws_close(-1) && !is_terminal_ws_close(i64::MIN) && !is_terminal_ws_close(70000));
    let e = FfiSyncEngine::new("https://example.com".into(), UID.into(), false).unwrap();
    let out = FfiOutboxTracker::new();
    let mut st: u64 = 0x9e3779b97f4a7c15;
    let mut next = move || { st ^= st << 13; st ^= st >> 7; st ^= st << 17; st };
    let ints = [i64::MIN, -1, 0, 1, 1000, 4002, 70000, i64::MAX];
    let strs = ["", "a", "https://example.com", "http://10.0.2.2", CH, PID, UID, "bad id", "\u{0}\u{1}ü", "a:b-c"];
    let pick_s = |n: u64| strs[(n as usize) % strs.len()].to_owned();
    for _ in 0..12_000 {
        let r = next(); let n = r as usize;
        let v = ints[n % ints.len()];
        match n % 16 {
            0 => { let _ = s.begin_login(pick_s(next()), r & 1 == 0); }
            1 => { let _ = s.complete_login(v, pick_s(next())); }
            2 => { let _ = s.cancel_login(v); }
            3 => { let _ = s.restore_verified(pick_s(next()), pick_s(next()), r & 1 == 0); }
            4 => { let _ = (s.on_terminal_close(v), s.on_unauthorized(), s.snapshot(), s.is_generation_current(v)); }
            5 => { let _ = (s.logout(r & 1 == 0), is_terminal_ws_close(v)); }
            6 => { let _ = e.on_ws_frame((0..(n % 64)).map(|i| ((r >> (i % 64)) as u8) ^ i as u8).collect()); }
            7 => { let _ = (e.on_closed(v), e.on_reconnect_timer(v), e.on_snapshot_complete()); }
            8 => { let _ = (e.set_foreground(r & 1 == 0), e.start(), e.stop(), e.reset(), e.retry_now()); }
            9 => { let _ = (e.invalidate_auth(), e.on_unauthorized(), e.on_abnormal_disconnect(), e.phase(), e.connect_path(), e.cursor_seq(), e.cursor_connection_id(), e.needs_reauth(), e.snapshot_in_flight()); }
            10 => { let _ = (canonical_server_origin(pick_s(next()), true), sync_backoff_delay_ms(v, ints[(n / 16) % 8])); }
            11 => { let _ = validate_client_message_id(pick_s(next())); }
            12 => { let _ = out.begin_send(pick_s(next()), pick_s(next()), pick_s(next()), pick_s(next())); }
            13 => { let _ = out.complete(pick_s(next()), pick_s(next())); }
            14 => { let _ = (out.is_pending(pick_s(next())), out.mark_ambiguous(pick_s(next())), out.retry_key(pick_s(next())), out.post_id_for(pick_s(next()))); }
            _ => { let _ = (out.is_completed_post(pick_s(next())), out.pending_len(), out.clear()); }
        }
    }
}
