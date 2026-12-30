use rustchat_lite_core::{models::*, normalize_mm_id, CoreError, CoreError::*};
use serde_json::{json, Value};
const RAW: &str = include_str!("fixtures/v062_real.json");
const UUID: &str = "6BA7B810-9DAD-11D1-80B4-00C04FD430C9";
const MM: &str = "PQU5ORR7IWE7DYFWYDYR9IBO3Y";
const CANON_MM: &str = "pqu5orr7iwe7dyfwydyr9ibo3y";
#[rustfmt::skip] fn canon(s: &str) -> bool { normalize_mm_id(s).ok().as_deref() == Some(s) }
#[rustfmt::skip] fn tv(v: &Value) -> Vec<u8> { serde_json::to_vec(v).unwrap() }
#[rustfmt::skip] fn del(v: &Value, k: &str) -> Value { let mut c = v.clone(); c.as_object_mut().unwrap().remove(k); c }
#[rustfmt::skip]
fn list_len(k: usize, b: &[u8]) -> Result<usize, CoreError> {
    match k { 0 => parse_channel_list(b).map(|v| v.len()), 1 => parse_session_list(b).map(|v| v.len()), 2 => parse_status_list(b).map(|v| v.len()), _ => parse_team_list(b).map(|v| v.len()) }
}
#[rustfmt::skip] fn is_itl(r: Result<usize, CoreError>, max: usize) -> bool { matches!(r, Err(InputTooLarge { actual, max: m }) if m == max && actual > m) }

#[test]
fn real_fixtures() {
    let f: Value = serde_json::from_str(RAW).unwrap();
    let rt = f["users_me_teams"].as_array().unwrap();
    let teams = parse_team_list(&tv(&f["users_me_teams"])).unwrap();
    assert_eq!(teams.len(), rt.len());
    assert!(teams.iter().all(|t| canon(&t.id) && t.team_type == "O"));
    assert!(teams.iter().all(|t| t.name == "lite-e2e-team"));
    assert_eq!(teams[0].display_name, "Lite E2E Team");
    assert_eq!(Team::from_json(&tv(&rt[0])).unwrap(), teams[0]);
    let tu = TeamUnread::from_json(&tv(&f["team_unread"])).unwrap();
    let tid = normalize_mm_id(f["meta"]["ids"]["team_id"].as_str().unwrap()).unwrap();
    assert_eq!(tu.team_id, tid);
    assert_eq!((tu.msg_count, tu.mention_count), (0, 0));
    let uid = f["meta"]["ids"]["user_a_id"].as_str().unwrap();
    assert_eq!(f["users_me"]["id"], uid); // fixtures captured under user_a token
    let ss = parse_session_list(&tv(&f["session_list"])).unwrap();
    assert_eq!(ss.len(), 12);
    assert!(ss.iter().all(|s| canon(&s.id) && s.user_id == uid));
    assert!(ss.iter().all(|s| canon(&s.user_id)));
    assert!(!format!("{:?}", ss[0]).contains("token"));
    let cs = parse_channel_list(&tv(&f["users_me_channels"])).unwrap();
    assert_eq!(cs.len(), 5);
    let (d, non_d): (Vec<_>, Vec<_>) = cs.iter().partition(|c| c.channel_type == "D");
    assert!(d.len() == 1 && d[0].team_id.is_empty() && non_d.len() == 4);
    assert!(non_d.iter().all(|c| canon(&c.team_id)));
    assert!(list_len(3, b"[]").unwrap() == 0 && list_len(2, b"[]").unwrap() == 0);
}

#[test]
fn status_and_negative_tables() {
    for st in ["online", "offline", "away", "dnd", "future_tok-1"] {
        let v = json!({"user_id": MM, "status": st, "manual": false, "last_activity_at": 9, "dnd_end_time": 0});
        let s = UserStatus::from_json(&tv(&v)).unwrap();
        assert_eq!((s.user_id.as_str(), s.status.as_str()), (CANON_MM, st));
        assert!(!s.manual);
    }
    let st = json!({"user_id": UUID, "status": "online", "manual": true, "last_activity_at": 1});
    let s2 = UserStatus::from_json(&tv(&del(&st, "dnd_end_time"))).unwrap();
    assert_eq!(s2.status, "online");
    let sl = parse_status_list(&tv(&json!([st.clone(), st]))).unwrap();
    assert!(sl.len() == 2 && sl[0].user_id == normalize_mm_id(UUID).unwrap());
    #[rustfmt::skip]
    let bad_st: Vec<Value> = vec![
        json!({"user_id": MM, "status": "", "manual": true, "last_activity_at": 1}), json!({"user_id": MM, "status": "a".repeat(33), "manual": true, "last_activity_at": 1}),
        json!({"user_id": MM, "status": "on line", "manual": true, "last_activity_at": 1}), json!({"user_id": MM, "status": "éé", "manual": true, "last_activity_at": 1}),
        json!({"user_id": MM, "status": "online", "manual": true, "last_activity_at": -1}), json!({"user_id": "bad", "status": "online", "manual": true, "last_activity_at": 1}),
        del(&st, "manual"), del(&st, "user_id"), del(&st, "status")];
    #[rustfmt::skip] let _ = bad_st.into_iter().map(|v| assert!(UserStatus::from_json(&tv(&v)).is_err())).count();
    let f: Value = serde_json::from_str(RAW).unwrap();
    let s0 = &f["session_list"][0];
    #[rustfmt::skip]
    let bad_s: Vec<(&str, Value, CoreError)> = vec![
        ("create_at", json!(-1), InvalidInput), ("expires_at", json!(-1), InvalidInput), ("last_activity_at", json!(-1), InvalidInput),
        ("token", json!("secret-tok"), InvalidInput), ("token", json!("x"), InvalidInput),
        ("device_id", json!(5), InvalidJson), ("is_oauth", Value::Null, InvalidJson), ("id", json!("bad"), InvalidId), ("user_id", json!("bad"), InvalidId)];
    for (field, val, err) in bad_s {
        let mut v = s0.clone();
        v[field] = val;
        assert_eq!(SessionInfo::from_json(&tv(&v)), Err(err.clone()));
        assert_eq!(parse_session_list(&tv(&json!([v]))).map(|_| ()), Err(err));
    }
    assert!(SessionInfo::from_json(&tv(&del(s0, "token"))).is_ok()); // missing token allowed
    #[rustfmt::skip] let skeys = ["id", "user_id", "device_id", "create_at", "expires_at", "last_activity_at", "is_oauth"];
    #[rustfmt::skip] let _ = skeys.map(|k| assert!(SessionInfo::from_json(&tv(&del(s0, k))).is_err()));
    for k in ["msg_count", "mention_count"] {
        let mut u = f["team_unread"].clone();
        u[k] = json!(-1);
        assert!(TeamUnread::from_json(&tv(&u)).is_err());
    }
    for k in ["team_id", "msg_count", "mention_count"] {
        assert!(TeamUnread::from_json(&tv(&del(&f["team_unread"], k))).is_err());
    }
    #[rustfmt::skip] let bad_t = [("type", json!("X")), ("name", json!("")), ("name", Value::Null), ("id", json!("bad")), ("name", json!("a".repeat(129)))];
    for (k, val) in bad_t {
        let mut t = f["users_me_teams"][0].clone();
        t[k] = val;
        assert!(Team::from_json(&tv(&t)).is_err());
        assert!(Team::from_json(&tv(&del(&t, k))).is_err());
    }
    #[rustfmt::skip] let sid = SessionInfo::from_json(&tv(&json!({"id": UUID, "user_id": MM, "device_id": "", "create_at": 0, "expires_at": 1, "last_activity_at": 0, "is_oauth": false}))).unwrap();
    #[rustfmt::skip] let (tid2, tuid) = (Team::from_json(&tv(&json!({"id": MM, "name": "n", "display_name": "d", "type": "I"}))).unwrap().id, TeamUnread::from_json(&tv(&json!({"team_id": MM, "msg_count": 1, "mention_count": 0}))).unwrap().team_id);
    #[rustfmt::skip] let _ = [(tid2, CANON_MM.to_string()), (tuid, CANON_MM.to_string()), (sid.id, normalize_mm_id(UUID).unwrap()), (sid.user_id, CANON_MM.to_string())].map(|(g, e)| assert_eq!(g, e));
}

#[test]
fn caps_and_pagination() {
    let big = vec![b' '; MAX_META_LIST_BYTES + 1];
    let cbig = vec![b' '; MAX_LIST_BYTES + 1];
    assert!(is_itl(list_len(2, &big), MAX_META_LIST_BYTES));
    assert!(is_itl(list_len(1, &big), MAX_META_LIST_BYTES));
    assert!(is_itl(list_len(3, &cbig), MAX_LIST_BYTES));
    assert!(is_itl(list_len(0, &cbig), MAX_LIST_BYTES));
    let f: Value = serde_json::from_str(RAW).unwrap();
    let rep = |v: &Value| tv(&json!(vec![v.clone(); MAX_LIST_ITEMS + 1]));
    let (s, c) = (rep(&f["session_list"][0]), rep(&f["users_me_channels"][0]));
    assert!(s.len() < MAX_META_LIST_BYTES && is_itl(list_len(1, &s), 1000));
    assert!(c.len() < MAX_LIST_BYTES && is_itl(list_len(0, &c), 1000));
    let many = format!("[{}]", "{},".repeat(100_000) + "{}").into_bytes();
    #[rustfmt::skip] let _ = [&many].map(|m| assert_eq!(list_len(0, m).map(|_| ()), Err(InputTooLarge { actual: 100_001, max: 1000 })));
    #[rustfmt::skip]
    let q_cases = [(None, None, DEFAULT_PER_PAGE, "?per_page=60".to_string()), (Some(MM), None, 60, format!("?per_page=60&before={CANON_MM}")),
        (None, Some(UUID), 0, format!("?per_page=1&after={}", normalize_mm_id(UUID).unwrap())), (None, None, u32::MAX, "?per_page=200".into()), (None, None, 1, "?per_page=1".into())];
    #[rustfmt::skip] let _ = q_cases.map(|(b, a, p, w)| assert_eq!(posts_page_query(b, a, p).unwrap(), w));
    assert_eq!(posts_page_query(Some(MM), Some(MM), 60), Err(InvalidInput));
    assert_eq!(posts_page_query(Some("bad"), None, 60), Err(InvalidId));
    #[rustfmt::skip] let shrinks = [(200, Some(100)), (60, Some(30)), (21, Some(10)), (20, None), (19, None), (0, None)];
    #[rustfmt::skip] let _ = shrinks.map(|(cur, exp)| assert_eq!(shrink_per_page_on_oversize(cur), exp));
}

#[test]
fn lcg_fuzz_lists() {
    let f: Value = serde_json::from_str(RAW).unwrap();
    let bases = [tv(&f["users_me_channels"]), tv(&f["session_list"])];
    let mut state = 0x9e3779b97f4a7c15u64;
    #[rustfmt::skip] let mut next = || { state = state.wrapping_mul(6364136223846793005).wrapping_add(1); (state >> 32) as usize };
    let (mut ok, mut err) = (0usize, 0usize);
    for i in 0..2_000 {
        let mut buf = bases[i % 2].clone();
        let pos = next() % (buf.len() + 1);
        let idx = pos % buf.len();
        if i % 3 == 0 {
            buf.truncate(pos);
        } else {
            buf[idx] = b'!' + (next() % 94) as u8;
        }
        let good = list_len(i % 2, &buf).is_ok();
        ok += good as usize;
        err += (!good) as usize;
        for k in 0..4 {
            let _ = list_len(k, &buf);
        }
    }
    assert!(ok > 100 && err > 100, "non-vacuity: ok={ok} err={err}");
}
