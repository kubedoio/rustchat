use rustchat_lite_core::{events::MAX_WS_FRAME_BYTES, MAX_JSON_BYTES};
use rustchat_lite_ffi::{protocol_ffi::*, FfiError};
use serde_json::{json, Value};

#[rustfmt::skip]
fn fixture() -> Value { serde_json::from_str(include_str!("../../core/tests/fixtures/v062_real.json")).unwrap() }
#[rustfmt::skip]
fn bytes(v: &Value) -> Vec<u8> { serde_json::to_vec(v).unwrap() }

#[test]
#[rustfmt::skip]
fn rest_records_match_real_fixture_and_pagination_order() {
    let f = fixture();
    let channels = parse_channel_list(bytes(&f["users_me_channels"])).unwrap(); let first_ch = parse_channel(bytes(&f["users_me_channels"][0])).unwrap();
    assert_eq!((first_ch.channel_type.as_str(), first_ch.display_name.as_str(), first_ch.name.as_str()), (f["users_me_channels"][0]["type"].as_str().unwrap(), f["users_me_channels"][0]["display_name"].as_str().unwrap(), f["users_me_channels"][0]["name"].as_str().unwrap()));
    assert!(!channels.is_empty() && channels[0] == first_ch && first_ch.team_id.len() == 26);
    let teams = parse_team_list(bytes(&f["users_me_teams"])).unwrap();
    assert_eq!((teams.len(), teams[0].team_type.as_str()), (1, "O"));
    assert_eq!((teams[0].name.as_str(), teams[0].display_name.as_str()), (f["users_me_teams"][0]["name"].as_str().unwrap(), f["users_me_teams"][0]["display_name"].as_str().unwrap())); let u2 = parse_team_unread(bytes(&json!({"team_id": teams[0].id, "msg_count": 7, "mention_count": 3}))).unwrap(); assert_eq!((u2.msg_count, u2.mention_count), (7, 3));
    let unread = parse_team_unread(bytes(&f["team_unread"])).unwrap(); assert_eq!(unread.team_id, teams[0].id);
    let sessions = parse_session_list(bytes(&f["session_list"])).unwrap(); assert_eq!(sessions.len(), f["session_list"].as_array().unwrap().len());
    assert!(sessions.iter().zip(f["session_list"].as_array().unwrap()).all(|(s, w)| s.user_id == w["user_id"].as_str().unwrap() && s.create_at == w["create_at"].as_i64().unwrap() && s.expires_at == w["expires_at"].as_i64().unwrap() && s.is_oauth == w["is_oauth"].as_bool().unwrap()));
    let mut so = f["session_list"][0].clone(); so["is_oauth"] = json!(true); assert!(parse_session_list(bytes(&json!([so]))).unwrap()[0].is_oauth);
    assert!(sessions.iter().all(|s| s.id.len() == 26 && s.user_id.len() == 26));
    let statuses = parse_status_list(bytes(&json!([{"user_id": sessions[0].user_id, "status": "online", "manual": true, "last_activity_at": 42}]))).unwrap();
    assert_eq!((statuses[0].status.as_str(), statuses[0].manual, statuses[0].last_activity_at), ("online", true, 42));
    let p = parse_post(bytes(&f["post_single"])).unwrap(); assert_eq!(p.id, f["post_single"]["id"].as_str().unwrap());
    let mut cp = f["post_single"].clone(); cp["root_id"] = json!("b1698bmuqtr9jbi58mo5u1y4ao"); cp["type"] = json!("custom"); cp["is_pinned"] = json!(true); let cp = parse_post(bytes(&cp)).unwrap(); assert_eq!((cp.root_id.as_str(), cp.post_type.as_str(), cp.create_at, cp.update_at, cp.is_pinned), ("b1698bmuqtr9jbi58mo5u1y4ao", "custom", f["post_single"]["create_at"].as_i64().unwrap(), f["post_single"]["update_at"].as_i64().unwrap(), true));
    let page = parse_post_page(bytes(&f["channel_posts"])).unwrap();
    assert_eq!(page.posts.len(), page.order.len());
    assert!(page.posts.iter().zip(&page.order).all(|(post, id)| &post.id == id));
    assert!(page.posts.windows(2).all(|w| w[0].create_at >= w[1].create_at));
    assert_eq!(page.oldest_post_id.as_deref(), page.order.last().map(String::as_str));
    assert_eq!(page.newest_post_id.as_deref(), page.order.first().map(String::as_str));
    assert!(page.posts.last().unwrap().create_at < page.posts[0].create_at);
    let mut rev = f["channel_posts"].clone(); rev["order"].as_array_mut().unwrap().reverse(); let rev = parse_post_page(bytes(&rev)).unwrap(); assert_eq!((rev.oldest_post_id, rev.newest_post_id), (page.oldest_post_id, page.newest_post_id));
}

#[test]
#[rustfmt::skip]
fn capability_and_error_boundaries_fail_closed() {
    use FfiError::*;
    let f = fixture(); let caps = parse_client_capabilities(bytes(&f["config_client_old"])).unwrap();
    assert_eq!(caps.mm_version, f["config_client_old"]["Version"].as_str().unwrap());
    let one = parse_client_capabilities(b"{\"Version\":\"9.5.0\",\"OpenId\":\"true\",\"GoogleOAuth\":\"false\",\"Office365OAuth\":\"false\"}".to_vec()).unwrap(); assert_eq!((one.oidc, one.google_oauth, one.office365_oauth), (true, false, false)); assert_eq!(shrink_per_page_on_oversize(21), Some(10));
    assert_eq!(parse_client_capabilities(b"{\"Version\":\"9.4.0\"}".to_vec()), Err(InvalidInput));
    assert_eq!(parse_client_capabilities(vec![b' '; MAX_JSON_BYTES + 1]), Err(InputTooLarge));
    assert_eq!(parse_post(b"{broken".to_vec()), Err(InvalidJson));
    assert_eq!(parse_post(Vec::new()), Err(InvalidInput));
    let mut bad = f["post_single"].clone();
    bad["id"] = json!("not-an-id");
    assert_eq!(parse_post(bytes(&bad)), Err(InvalidId));
    assert_eq!(parse_ws_event(vec![b' '; MAX_WS_FRAME_BYTES + 1]), Err(InputTooLarge));
    let (bid, aid) = (Some("iddhcze66pfjdc5mhxme55mwnr".to_string()), Some("iddhcze66pfjdc5mhxme55mwnr".to_string()));
    assert_eq!(posts_page_query(bid.clone(), aid, 60), Err(InvalidInput));
    assert_eq!(posts_page_query(None, None, -5).unwrap(), "?per_page=1");
    assert_eq!(posts_page_query(bid, None, 999).unwrap(), "?per_page=200&before=iddhcze66pfjdc5mhxme55mwnr");
    assert_eq!(shrink_per_page_on_oversize(60), Some(30));
    assert_eq!((shrink_per_page_on_oversize(20), shrink_per_page_on_oversize(-1), shrink_per_page_on_oversize(i64::MAX)), (None, None, None));
}

#[test]
#[rustfmt::skip]
fn http_classification_covers_every_kind_and_bad_status() {
    for (status, kind, retryable) in [(400, "invalid_request", false), (401, "unauthorized", false), (403, "forbidden", false), (404, "not_found", false), (409, "conflict", false), (429, "rate_limited", true), (501, "unsupported", false), (503, "server", true), (302, "malformed_response", false)] {
        let r = classify_http_status(status, Some("5".into()), None);
        assert_eq!((r.ok, r.kind.as_str(), r.retryable, r.status), (false, kind, retryable, status));
        assert_eq!(r.retry_after_ms, Some(5_000));
    }
    assert_eq!(classify_http_status(200, None, None), HttpStatusRecord { ok: true, kind: "ok".into(), status: 200, retry_after_ms: None, retryable: false });
    assert_eq!(classify_http_status(200, None, Some("unsupported".into())).kind, "unsupported");
    assert_eq!(classify_http_status(429, Some("18446744073709551615".into()), None).retry_after_ms, None);
    for s in [99999, -1] {
        let r = classify_http_status(s, Some("5".into()), None);
        assert_eq!((r.ok, r.kind.as_str(), r.retryable, r.status, r.retry_after_ms), (false, "malformed_response", false, s, None));
    }
}

#[test]
#[rustfmt::skip]
fn ws_event_record_maps_all_variants() {
    let f = fixture();
    let h = parse_ws_event(bytes(&f["ws_hello"])).unwrap(); assert_eq!((h.kind.as_str(), h.seq, h.connection_id.as_deref(), h.server_version.as_deref()), ("hello", Some(0), f["ws_hello"]["data"]["connection_id"].as_str(), f["ws_hello"]["data"]["server_version"].as_str()));
    let posted = parse_ws_event(bytes(&f["ws_posted"])).unwrap();
    assert_eq!((posted.kind.as_str(), posted.channel_type.as_deref()), ("posted", Some("O")));
    assert_eq!(posted.post.as_ref().unwrap().id, f["post_single"]["id"].as_str().unwrap());
    let edited = parse_ws_event(bytes(&f["ws_post_edited"])).unwrap(); let deleted = parse_ws_event(bytes(&f["ws_post_deleted"])).unwrap();
    assert_eq!((edited.kind.as_str(), edited.post.unwrap().delete_at), ("post_edited", 0));
    assert_eq!(deleted.kind, "post_deleted");
    assert!(deleted.post.unwrap().delete_at > 0);
    let viewed = parse_ws_event(bytes(&f["ws_channel_viewed"])).unwrap();
    assert_eq!((viewed.kind.as_str(), viewed.seq, viewed.channel_id.is_some()), ("channel_viewed", Some(9), true));
    let typing = parse_ws_event(bytes(&f["ws_typing"])).unwrap();
    assert_eq!((typing.kind.as_str(), typing.event_name.as_deref(), typing.seq, typing.post.is_none()), ("other", Some("typing"), Some(8), true));
    let mk = |event: &str, data: Value| bytes(&json!({"event": event, "seq": 11, "data": data}));
    let resync = parse_ws_event(mk("resync_required", json!({"reason": "session_expired", "connection_id": "conn-1", "last_seq": 4}))).unwrap();
    assert!(resync.is_snapshot_refresh && !h.is_snapshot_refresh && !posted.is_snapshot_refresh && !viewed.is_snapshot_refresh);
    assert_eq!((resync.kind.as_str(), resync.reason.as_deref(), resync.last_seq), ("resync_required", Some("session_expired"), Some(4))); let unread = parse_ws_event(mk("post_unread", json!({"channel_id": "huoo8q3h13ntfy8shhtm5amtwo", "post_id": "iddhcze66pfjdc5mhxme55mwnr", "msg_count": 2, "mention_count": 1}))).unwrap();
    assert_eq!((unread.kind.as_str(), unread.msg_count, unread.mention_count, unread.post_id.is_some()), ("post_unread", Some(2), Some(1), true));
    assert_eq!((unread.channel_id.as_deref(), unread.post_id.as_deref(), resync.connection_id.as_deref()), (Some("huoo8q3h13ntfy8shhtm5amtwo"), Some("iddhcze66pfjdc5mhxme55mwnr"), Some("conn-1")));
    let st = parse_ws_event(mk("status_change", json!({"user_id": "q5ozsccp1jyotk5sg8izac69cc", "status": "dnd"}))).unwrap();
    assert_eq!((st.kind.as_str(), st.user_id.as_deref(), st.status.as_deref()), ("status_change", Some("q5ozsccp1jyotk5sg8izac69cc"), Some("dnd")));
}
