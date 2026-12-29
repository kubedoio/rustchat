use rustchat_lite_core::{normalize_mm_id, protocol::*, CoreError, CoreError::*, MAX_JSON_BYTES};
use serde_json::{json, Value};
use std::collections::BTreeMap;
const ID1: &str = "ne9rk39eucjp8jnsejubef4yyy";
const ID2: &str = "pqu5orr7iwe7dyfwydyr9ibo3y";
const ID3: &str = "pqu5orr7iwe7dyfwydyr9ibo3r";
const UUID1: &str = "123e4567-e89b-12d3-a456-426614174000";
const TU: &str = "PQU5ORR7IWE7DYFWYDYR9IBO3Y";
const CH: &str = r#"{"id":"NE9RK39EUCJP8JNSEJUBEF4YYY","create_at":1,"update_at":2,"delete_at":0,"team_id":"PQU5ORR7IWE7DYFWYDYR9IBO3Y","type":"O","display_name":"Town","name":"town","header":"h","purpose":"p","last_post_at":3,"total_msg_count":9,"creator_id":"","extra":[1]}"#;
const PS: &str = r#"{"id":"NE9RK39EUCJP8JNSEJUBEF4YYY","create_at":1,"update_at":2,"delete_at":0,"edit_at":0,"user_id":"6BA7B810-9DAD-11D1-80B4-00C04FD430C9","channel_id":"6BA7B810-9DAD-11D1-80B4-00C04FD430C8","root_id":"","original_id":"","message":"hi","type":"","props":{},"hashtags":"","file_ids":[],"pending_post_id":"p","is_pinned":false,"metadata":{},"is_bot":false,"edit_history":[],"future":1}"#;
const VALID2: &str = r#"{"order":["123E4567-E89B-12D3-A456-426614174000","PQU5ORR7IWE7DYFWYDYR9IBO3Y"],"posts":{"NE9RK39EUCJP8JNSEJUBEF4YYY":{"id":"123e4567-e89b-12d3-a456-426614174000","create_at":1,"update_at":2,"delete_at":0,"edit_at":0,"user_id":"6BA7B810-9DAD-11D1-80B4-00C04FD430C9","channel_id":"6BA7B810-9DAD-11D1-80B4-00C04FD430C8","root_id":"","original_id":"","message":"hi","type":"","props":{},"hashtags":"","file_ids":[],"pending_post_id":"p","is_pinned":false,"metadata":{},"is_bot":false,"edit_history":[],"future":1},"6ba7b810-9dad-11d1-80b4-00c04fd430c8":{"id":"pqu5orr7iwe7dyfwydyr9ibo3y","create_at":1,"update_at":2,"delete_at":0,"edit_at":0,"user_id":"6BA7B810-9DAD-11D1-80B4-00C04FD430C9","channel_id":"6BA7B810-9DAD-11D1-80B4-00C04FD430C8","root_id":"","original_id":"","message":"hi","type":"","props":{},"hashtags":"","file_ids":[],"pending_post_id":"p","is_pinned":false,"metadata":{},"is_bot":false,"edit_history":[],"future":1}}}"#;
fn set_k(b: &str, k: &str, v: &str) -> Vec<u8> {
    let mut j: Value = serde_json::from_str(b).unwrap();
    j[k] = json!(v);
    serde_json::to_vec(&j).unwrap()
}
fn drop_k(b: &str, k: &str) -> Vec<u8> {
    let mut j: Value = serde_json::from_str(b).unwrap();
    j.as_object_mut().unwrap().remove(k);
    serde_json::to_vec(&j).unwrap()
}
fn ch2(t: &str, m: &str) -> Result<Channel, CoreError> {
    let s = format!("\"type\":\"{t}\"");
    Channel::from_json(CH.replace("\"type\":\"O\"", &s).replace(TU, m).as_bytes())
}
fn pv(id: &str) -> Value {
    serde_json::from_str(&PS.replace("NE9RK39EUCJP8JNSEJUBEF4YYY", id)).unwrap()
}
#[rustfmt::skip]
fn idn(i: usize) -> String { normalize_mm_id(&format!("00000000-0000-0000-0000-{i:012}")).unwrap() }
#[rustfmt::skip]
fn mp(n: usize) -> BTreeMap<String, Value> { (1..=n).map(|i| (idn(i), pv(&idn(i)))).collect() }
fn item_page_ok(n: usize) -> bool {
    po(json!(mp(n).keys().collect::<Vec<_>>()), json!(mp(n))).is_ok()
}
#[rustfmt::skip]
fn po(o: Value, p: Value) -> Result<PostPage, CoreError> { PostPage::from_json(json!({"order": o, "posts": p}).to_string().as_bytes()) }
#[rustfmt::skip]
fn canon(s: &str) -> bool {
    normalize_mm_id(s).ok().as_deref() == Some(s)
}
#[rustfmt::skip]
fn pok(p: &Post) -> bool { canon(&p.id) && canon(&p.channel_id) && canon(&p.user_id) && (p.root_id.is_empty() || canon(&p.root_id)) }
#[rustfmt::skip]
fn gok(g: &PostPage) -> bool { g.order.len() <= 1000 && g.posts.len() <= 1000 && g.order.iter().all(|i| g.posts.contains_key(i)) && g.posts.keys().all(|k| canon(k)) && g.posts.values().all(pok) }
#[rustfmt::skip]
fn clean<T>(r: &Result<T, CoreError>) -> bool { r.as_ref().err().is_none_or(|e| !format!("{e:?} {e}").contains("leak-canary")) }
#[rustfmt::skip]
fn cok(c: &Channel) -> bool { canon(&c.id) && (c.team_id.is_empty() || canon(&c.team_id)) }
#[rustfmt::skip]
fn pg_cases() -> Vec<(Result<PostPage, CoreError>, Option<CoreError>)> { vec![(PostPage::from_json(br#"{"posts":{}}"#), Some(InvalidJson)), (PostPage::from_json(br#"{"order":[]}"#), Some(InvalidJson)), (PostPage::from_json(b""), Some(EmptyInput)), (po(json!([ID1, "9999999999999999999999999h"]), json!({ID1: pv(ID1)})), Some(InvalidInput)), (po(json!([ID1, ID1]), json!({ID1: pv(ID1)})), Some(InvalidInput)), (po(json!([]), json!({ID1: pv(ID2)})), Some(InvalidId)), (po(json!([]), json!(BTreeMap::from([(ID1.to_string(), pv(ID1)), (ID1.to_uppercase(), pv(ID1))]))), Some(InvalidId)),] }

#[test]
fn protocol_rules() {
    let c = Channel::from_json(CH.as_bytes()).unwrap();
    assert!(c.id == ID1 && c.team_id == ID2 && c.channel_type == "O");
    assert!(c.display_name == "Town" && c.name == "town" && c.header == "h");
    assert!(c.purpose == "p" && c.last_post_at == 3);
    assert!(ch2("O", TU).is_ok() && ch2("P", TU).is_ok());
    assert!(ch2("D", "").unwrap().team_id.is_empty() && ch2("G", "").unwrap().team_id.is_empty());
    let ub = CH.replace("NE9RK39EUCJP8JNSEJUBEF4YYY", UUID1);
    assert_eq!(Channel::from_json(ub.as_bytes()).unwrap().id, ID1);
    for row in "X:PQU5ORR7IWE7DYFWYDYR9IBO3Y|O:|P:|D:PQU5ORR7IWE7DYFWYDYR9IBO3Y|G:PQU5ORR7IWE7DYFWYDYR9IBO3Y".split('|') {
        let (t, m) = row.split_once(':').unwrap();
        assert_eq!(ch2(t, m).err(), Some(InvalidInput));
    }
    let r = Channel::from_json(&set_k(CH, "id", ""));
    assert!(ch2("O", "bad").err() == Some(InvalidId) && r.err() == Some(InvalidId));
    for k in "id|name|last_post_at".split('|') {
        assert_eq!(Channel::from_json(&drop_k(CH, k)).err(), Some(InvalidJson));
    }
    assert_eq!(Channel::from_json(b""), Err(EmptyInput));
    let bh = Channel::from_json(&set_k(CH, "header", &"h".repeat(90_000))).unwrap();
    assert_eq!(bh.header.len(), 90_000);
    let cb = vec![b' '; Post::MAX_POST_BYTES + 1];
    assert!(matches!(Channel::from_json(&cb), Err(InputTooLarge { .. })));
    let e = Channel::from_json(br#"{"id":"leak-canary""#).unwrap_err();
    assert!(e == InvalidJson && !format!("{e:?} {e}").contains("leak-canary"));
    let ps = |k: &str, v: &str| Post::from_json(&set_k(PS, k, v));
    let p = Post::from_json(PS.as_bytes()).unwrap();
    assert!(p.id == ID1 && p.channel_id == ID2 && p.user_id == ID3 && p.root_id.is_empty());
    assert_eq!(ps("root_id", &UUID1.to_uppercase()).unwrap().root_id, ID1);
    assert!(p.create_at == 1 && p.update_at == 2 && p.delete_at == 0 && !p.is_pinned);
    let lt = ps("type", &"s".repeat(200)).unwrap();
    let lm = ps("message", &"é".repeat(5000)).unwrap();
    assert_eq!(lt.post_type.len(), 200);
    assert_eq!(lm.message.chars().count(), 5000);
    assert_eq!(Post::MAX_POST_BYTES, 2 * 1024 * 1024);
    let f = format!("\"props\":{{\"pad\":\"{}\"}}", "x".repeat(90_000));
    let big = PS.replace("\"props\":{}", &f);
    assert!(big.len() > MAX_JSON_BYTES && Post::from_json(big.as_bytes()).is_ok());
    let mut op = PS.as_bytes().to_vec();
    op.resize(Post::MAX_POST_BYTES, b' ');
    assert!(Post::from_json(&op).is_ok());
    op.push(b' ');
    assert!(matches!(Post::from_json(&op), Err(InputTooLarge { .. })));
    for k in "id|channel_id|user_id|root_id".split('|') {
        assert_eq!(ps(k, "bad").err(), Some(InvalidId));
    }
    for k in "create_at|message|update_at|is_pinned".split('|') {
        assert_eq!(Post::from_json(&drop_k(PS, k)).err(), Some(InvalidJson));
    }
    assert_eq!(Post::from_json(b""), Err(EmptyInput));
    let pp = PostPage::from_json(VALID2.as_bytes()).unwrap();
    assert!(pp.order == [ID1, ID2] && pp.posts.contains_key(ID1));
    assert_eq!(PostPage::MAX_PAGE_ITEMS, 1_000);
    assert_eq!(PostPage::MAX_PAGE_BYTES, 4 * 1024 * 1024);
    let mut e = VALID2.as_bytes().to_vec();
    e.resize(PostPage::MAX_PAGE_BYTES, b' ');
    assert!(PostPage::from_json(&e).is_ok());
    e.push(b' ');
    assert!(matches!(PostPage::from_json(&e), Err(InputTooLarge { .. })));
    assert!(item_page_ok(1_000) && item_page_ok(400));
    let (actual, max) = (1001, 1_000);
    let r1 = po(json!([]), json!(mp(actual)));
    let r2 = po(json!(vec![ID1; actual]), json!({}));
    assert_eq!(r1.err(), Some(InputTooLarge { actual, max }));
    assert_eq!(r2.err(), Some(InputTooLarge { actual, max }));
    assert!(pg_cases().into_iter().all(|(r, w)| r.err() == w));
    let pj = VALID2.replace("\"hi\"", "\"leak-canary\"");
    let s1 = CH.replace("Town", "leak-canary");
    let s2 = PS.replace("\"hi\"", "\"leak-canary\"");
    let seeds = [s1, s2, pj];
    let mut st: u64 = 0x9e3779b97f4a7c15;
    let mut ok_n = [0usize; 3];
    for i in 0..3_000 {
        let mut b = seeds[i % 3].as_bytes().to_vec();
        for _ in 0..(i / 3 % 4) {
            st = st.wrapping_mul(6364136223846793005).wrapping_add(1);
            b.extend_from_slice(b"leak-canary");
            let pos = (st >> 33) as usize % b.len();
            b[pos] = (st >> 24) as u8;
            b.truncate(16 + (st as usize >> 7) % (b.len() - 15));
        }
        let rc = Channel::from_json(&b);
        let rp = Post::from_json(&b);
        let rg = PostPage::from_json(&b);
        ok_n[0] += rc.is_ok() as usize;
        ok_n[1] += rp.is_ok() as usize;
        ok_n[2] += rg.is_ok() as usize;
        assert!(clean(&rc) && clean(&rp) && clean(&rg));
        assert!(rc.iter().all(cok) && rp.iter().all(pok) && rg.iter().all(gok));
    }
    assert!(ok_n.iter().all(|&n| n > 0), "{ok_n:?}");
}
