use rustchat_lite_core::{normalize_mm_id, LiteUser, MAX_JSON_BYTES};
use serde_json::{from_str, Value};
const RAW: &str = include_str!("fixtures/v062_real.json");
const IMG: &str = "ghcr.io/kubedoio/rustchat-backend:0.6.2";
const PIN: &str = "9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc";
const DIGEST: &str = "sha256:65f38f58c8b2aeaa512b0d0badfe5b4dcb6c695ef500307deb215706e75a6ac1";
fn mm_id(v: &Value) -> &str {
    let s = v.as_str().unwrap();
    assert_eq!(normalize_mm_id(s).as_deref(), Ok(s));
    s
}
fn tokens_ok(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.values().all(tokens_ok) && m.get("token").is_none_or(|t| t == ""),
        Value::Array(a) => a.iter().all(tokens_ok),
        _ => true,
    }
}
fn post_of(f: &Value, ev: &str) -> Value {
    assert_eq!(f["event"], ev);
    let s = f["data"]["post"].as_str().unwrap();
    let p: Value = from_str(s).unwrap();
    mm_id(&p["id"]);
    mm_id(&p["channel_id"]);
    p
}
fn has_hist(p: &Value) -> bool {
    let h = p["edit_history"].as_array();
    h.is_some_and(|x| !x.is_empty())
}
#[test]
fn http_contract() {
    assert!(RAW.len() < MAX_JSON_BYTES);
    let v: Value = from_str(RAW).unwrap();
    let m = &v["meta"];
    assert_eq!(m["backend_image"], IMG);
    assert_eq!(m["backend_pin"], PIN);
    assert_eq!(m["backend_digest"], DIGEST);
    assert!(tokens_ok(&v));
    assert_eq!(m["status_codes"]["api_error_401"], 401);
    assert_eq!(m["status_codes"]["api_error_501"], 501);
    let me = &v["users_me"];
    let u = LiteUser::from_json(me.to_string().as_bytes()).unwrap();
    assert_eq!(u.username, "lite_user_a");
    assert_eq!(u.id, mm_id(&me["id"]));
    assert_eq!(me["email"], "lite_user_a@example.invalid");
    let teams = v["users_me_teams"].as_array().unwrap();
    assert!(!teams.is_empty() && teams.iter().all(|t| mm_id(&t["id"]).len() == 26));
    let chans = v["users_me_channels"].as_array().unwrap();
    assert!(chans.iter().all(|c| mm_id(&c["id"]).len() == 26));
    let types: Vec<&str> = chans.iter().map(|c| c["type"].as_str().unwrap()).collect();
    assert!(["O", "P", "D"].iter().all(|t| types.contains(t)));
    mm_id(&v["team_unread"]["team_id"]);
    assert_eq!(v["channel_view_me"]["status"], "OK");
    assert!(v["team_unread"]["msg_count"].is_i64());
    assert_eq!(v["api_error_501"]["status_code"], 501);
    assert_eq!(v["api_error_401"]["error"]["code"], "UNAUTHORIZED");
    let cfg = &v["config_client_old"];
    assert!(serde_json::to_string(cfg).unwrap().len() < 65_536);
    let flag = |k| matches!(cfg[k].as_str(), Some("true" | "false"));
    assert!(flag("EnablePushNotifications") && flag("EnableCalls"));
    assert!(flag("EnableUserTypingMessages") && flag("SendPushNotifications"));
    let cp = &v["channel_posts"];
    assert!(serde_json::to_string(cp).unwrap().len() < 4 * 1024 * 1024);
    let order = cp["order"].as_array().unwrap();
    assert!(!order.is_empty() && order.iter().all(|x| mm_id(x).len() == 26));
    let posts = cp["posts"].as_object().unwrap();
    assert!(posts.values().any(has_hist) && posts.len() >= 4);
    let single = &v["post_single"];
    mm_id(&single["id"]);
    let eh = &single["edit_history"][0];
    assert!(has_hist(single) && eh["timestamp"].is_i64() && eh["message"].is_string());
    let sess = v["session_list"].as_array().unwrap();
    assert!(sess.iter().all(|s| s["token"] == "") && !sess.is_empty());
    let h = &v["ws_hello"];
    assert_eq!(h["event"], "hello");
    assert!(h["seq"].is_i64() && h["data"]["connection_id"].is_string());
    let pp = post_of(&v["ws_posted"], "posted");
    let ep = post_of(&v["ws_post_edited"], "post_edited");
    let dp = post_of(&v["ws_post_deleted"], "post_deleted");
    assert_eq!(pp["id"], ep["id"]);
    assert!(has_hist(&ep) && dp["delete_at"].as_i64().unwrap() > 0);
    assert_eq!(v["ws_typing"]["event"], "typing");
    mm_id(&v["ws_typing"]["data"]["user_id"]);
    assert_eq!(v["ws_channel_viewed"]["event"], "channel_viewed");
    mm_id(&v["ws_channel_viewed"]["data"]["channel_id"]);
}
