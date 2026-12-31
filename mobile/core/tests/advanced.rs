use rustchat_lite_core::{
    advanced::*,
    capabilities::{classify_status, ApiErrorKind, CapabilityError, ClientCapabilities},
    protocol::PostPage,
    CoreError as E, MAX_JSON_BYTES,
};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/advanced.json");
const CH: &str = "huoo8q3h13ntfy8shhtm5amtwo";
const U1: &str = "q5ozsccp1jyotk5sg8izac69cc";
const U2: &str = "6ri3pmiusb8wfk44gpicmqb9oc";
const TEAM: &str = "b1698bmuqtr9jbi58mo5u1y4ao";
const UUID_1: &str = "123E4567-E89B-12D3-A456-426614174000";
const UUID_1_CANON: &str = "ne9rk39eucjp8jnsejubef4yyy";
const MARK: &str = "SECRETMARKER987";

fn fx() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn non_leaking(err: &E) {
    let s = format!("{err:?} {err}");
    assert!(!s.contains(MARK), "leaked marker: {s}");
}

#[test]
fn id_and_path_injection_guards() {
    assert_eq!(normalize_user_segment("me").unwrap(), "me");
    assert_eq!(normalize_user_segment(UUID_1).unwrap(), UUID_1_CANON);
    for bad in [
        "me/",
        "me?",
        "../me",
        "me\n",
        "",
        " ",
        "01234567890123456789012345",
        "ne9rk39eucjp8jnsejubef4yyy/extra",
        "ne9rk39eucjp8jnsejubef4yyy?x=1",
        "ne9rk39eucjp8jnsejubef4yyy#f",
        "ne9rk39eucjp8jnsejubef4yyy%2F",
        "6BA7B810-9DAD-11D1-80B4-00C04FD430C",
    ] {
        let err = normalize_user_segment(bad).unwrap_err();
        assert_eq!(err, E::InvalidId);
    }
    for path_result in [
        thread_posts_path("bad/../id", 60, None),
        followed_threads_path("me?admin=1", TEAM, 0, 25, false),
        followed_threads_path("me", &format!("{TEAM}/.."), 0, 25, false),
        thread_following_path("me", TEAM, "id#x"),
        thread_mark_read_path("me", TEAM, "id\n", 1),
        team_search_path("t/1"),
        remove_reaction_path(&format!("{CH}?x=1"), "thumbsup"),
        pin_post_path("p/1"),
        unpin_post_path("p%2F1"),
        pinned_posts_path("c#1", 0, 100),
        channel_notify_props_path(CH, "../other"),
        file_preview_path("f/1"),
        file_thumbnail_path("f?1"),
        file_download_path(""),
        file_info_path("f\n"),
    ] {
        let e = path_result.unwrap_err();
        assert_eq!(e, E::InvalidId);
        non_leaking(&e);
    }
}

#[test]
fn thread_paths_and_reply_builder() {
    let p1 = thread_posts_path(UUID_1, 0, None).unwrap();
    assert_eq!(p1, format!("/api/v4/posts/{UUID_1_CANON}/thread?limit=1"));
    let p2 = thread_posts_path(CH, 500, Some(U2)).unwrap();
    assert_eq!(
        p2,
        format!("/api/v4/posts/{CH}/thread?limit=100&cursor={U2}")
    );
    let p3 = thread_posts_path(CH, 60, Some("")).unwrap();
    assert_eq!(p3, format!("/api/v4/posts/{CH}/thread?limit=60"));
    assert_eq!(
        thread_posts_path(CH, 60, Some("bad cursor")).unwrap_err(),
        E::InvalidId
    );

    assert_eq!(
        followed_threads_path("me", TEAM, 2, 25, true).unwrap(),
        format!("/api/v4/users/me/teams/{TEAM}/threads?page=2&per_page=25&unread=true")
    );
    assert_eq!(
        followed_threads_path(U1, TEAM, 0, 999, false).unwrap(),
        format!("/api/v4/users/{U1}/teams/{TEAM}/threads?page=0&per_page=100&unread=false")
    );
    assert_eq!(
        thread_following_path("me", TEAM, UUID_1).unwrap(),
        format!("/api/v4/users/me/teams/{TEAM}/threads/{UUID_1_CANON}/following")
    );
    assert_eq!(
        thread_mark_read_path(U1, TEAM, UUID_1, 1_700_000_000_000).unwrap(),
        format!("/api/v4/users/{U1}/teams/{TEAM}/threads/{UUID_1_CANON}/read/1700000000000")
    );
    assert_eq!(
        thread_mark_read_path("me", TEAM, UUID_1, -1).unwrap_err(),
        E::InvalidInput
    );

    let body: Value = serde_json::from_str(
        &build_reply_body(CH, "hello reply", UUID_1, &[U2.to_owned()], Some("cmid-1")).unwrap(),
    )
    .unwrap();
    assert_eq!(body["channel_id"], CH);
    assert_eq!(body["root_id"], UUID_1_CANON);
    assert_eq!(body["message"], "hello reply");
    assert_eq!(body["file_ids"][0], U2);
    assert_eq!(body["client_msg_id"], "cmid-1");

    let no_client: Value = serde_json::from_str(
        &build_reply_body(CH, "", UUID_1_CANON, &[U2.to_owned()], Some("")).unwrap(),
    )
    .unwrap();
    assert_eq!(no_client["message"], "");
    assert!(no_client.get("client_msg_id").is_none());

    assert_eq!(
        build_reply_body(CH, "hi", "", &[], None).unwrap_err(),
        E::InvalidInput
    );
    assert_eq!(
        build_reply_body(CH, "hi", "  ", &[], None).unwrap_err(),
        E::InvalidInput
    );
    assert_eq!(
        build_reply_body(CH, "  ", UUID_1, &[], None).unwrap_err(),
        E::InvalidInput
    );
    assert_eq!(
        build_reply_body(CH, "ok", "bad-root", &[], None).unwrap_err(),
        E::InvalidId
    );
    let over_msg = build_reply_body(CH, &"x".repeat(4001), UUID_1, &[], None).unwrap_err();
    assert_eq!(
        over_msg,
        E::InputTooLarge {
            actual: 4001,
            max: 4000
        }
    );
    let eleven = vec![U2.to_owned(); 11];
    assert_eq!(
        build_reply_body(CH, "ok", UUID_1, &eleven, None).unwrap_err(),
        E::InputTooLarge {
            actual: 11,
            max: 10
        }
    );
    assert_eq!(
        build_reply_body(CH, "ok", UUID_1, &["bad".into()], None).unwrap_err(),
        E::InvalidId
    );
    let bad_cm = format!("{MARK}\nX");
    let e = build_reply_body(CH, "ok", UUID_1, &[], Some(&bad_cm)).unwrap_err();
    assert_eq!(e, E::InvalidInput);
    non_leaking(&e);

    let id64 = "a".repeat(64);
    let v64: Value = serde_json::from_str(
        &build_reply_body(CH, "ok", UUID_1, &[], Some(&format!("  {id64}  "))).unwrap(),
    )
    .unwrap();
    assert_eq!(v64["client_msg_id"], id64);
    assert_eq!(
        build_reply_body(CH, "ok", UUID_1, &[], Some(&"a".repeat(65))).unwrap_err(),
        E::InputTooLarge {
            actual: 65,
            max: 64
        }
    );
    let multi64 = "é".repeat(32);
    assert_eq!(multi64.len(), 64);
    let vm: Value =
        serde_json::from_str(&build_reply_body(CH, "ok", UUID_1, &[], Some(&multi64)).unwrap())
            .unwrap();
    assert_eq!(vm["client_msg_id"], multi64.as_str());
    let multi66 = "é".repeat(33);
    assert_eq!(
        build_reply_body(CH, "ok", UUID_1, &[], Some(&multi66)).unwrap_err(),
        E::InputTooLarge {
            actual: 66,
            max: 64
        }
    );
    let padded: Value = serde_json::from_str(
        &build_reply_body(CH, "ok", UUID_1, &[], Some("  abc-123  ")).unwrap(),
    )
    .unwrap();
    assert_eq!(padded["client_msg_id"], "abc-123");
    let ws_only: Value =
        serde_json::from_str(&build_reply_body(CH, "ok", UUID_1, &[], Some(" \t\n ")).unwrap())
            .unwrap();
    assert!(ws_only.get("client_msg_id").is_none());
}

#[test]
fn thread_posts_pages_dedup_root_and_bounds() {
    let f = fx();
    let b1 = serde_json::to_vec(&f["thread_posts_page1"]).unwrap();
    let p1 = ThreadPostsPage::from_json(&b1).unwrap();
    let ids = &f["ids"];
    let root_id = ids["root"].as_str().unwrap();
    assert_eq!(p1.root.id, root_id);
    assert_eq!(p1.root.root_id, "");
    assert_eq!(p1.replies.len(), 1);
    assert_eq!(p1.ordered_posts.len(), 2);
    assert_eq!(p1.order.len(), 2);
    assert_eq!(
        p1.next_cursor.as_deref(),
        Some(ids["reply1"].as_str().unwrap())
    );

    let b2 = serde_json::to_vec(&f["thread_posts_page2_dedup"]).unwrap();
    let p2 = ThreadPostsPage::from_json(&b2).unwrap();
    assert_eq!(p2.order.len(), 3);
    assert_eq!(p2.ordered_posts.len(), 3);
    assert_eq!(p2.replies.len(), 2);
    assert_eq!(p2.replies[0].id, ids["reply1"].as_str().unwrap());
    assert_eq!(p2.replies[1].id, ids["reply2"].as_str().unwrap());
    assert!(p2.next_cursor.is_none());
    assert_eq!(p1.root.file_ids.len(), 1);

    // next_cursor "" treated as done
    let mut v = f["thread_posts_page1"].clone();
    v["next_cursor"] = json!("");
    assert!(ThreadPostsPage::from_json(&serde_json::to_vec(&v).unwrap())
        .unwrap()
        .next_cursor
        .is_none());

    // Root missing from posts map
    let mut v2 = f["thread_posts_page1"].clone();
    v2["posts"].as_object_mut().unwrap().remove(root_id);
    assert!(ThreadPostsPage::from_json(&serde_json::to_vec(&v2).unwrap()).is_err());

    // Reply root_id mismatch rejected
    let mut bad_reply = f["thread_posts_page1"].clone();
    let r1 = ids["reply1"].as_str().unwrap();
    bad_reply["posts"][r1]["root_id"] = json!("mqq17n8adtbq9p15jfstm1zkua");
    assert_eq!(
        ThreadPostsPage::from_json(&serde_json::to_vec(&bad_reply).unwrap()).unwrap_err(),
        E::InvalidInput
    );

    // Root not first (first entry has non-empty root_id)
    let mut swapped = f["thread_posts_page1"].clone();
    swapped["order"] = json!([r1, root_id]);
    assert_eq!(
        ThreadPostsPage::from_json(&serde_json::to_vec(&swapped).unwrap()).unwrap_err(),
        E::InvalidInput
    );

    // Empty order rejected
    let empty = br#"{"order":[],"posts":{},"next_cursor":null}"#;
    assert!(ThreadPostsPage::from_json(empty).is_err());

    // Oversized bytes rejected before parse
    let big = vec![b' '; MAX_PAGE_BYTES_FOR_TEST + 1];
    assert!(matches!(
        ThreadPostsPage::from_json(&big),
        Err(E::InputTooLarge { .. })
    ));

    // Excessive raw order count (>1000) rejected before dedup
    let dup_order: Vec<&str> = vec![root_id; 1001];
    let dup_json = json!({"order": dup_order, "posts": {}, "next_cursor": null});
    assert_eq!(
        ThreadPostsPage::from_json(&serde_json::to_vec(&dup_json).unwrap()).unwrap_err(),
        E::InputTooLarge {
            actual: 1001,
            max: 1000
        }
    );

    assert_eq!(
        ThreadPostsPage::from_json(b"{").unwrap_err(),
        E::InvalidJson
    );
}

const MAX_PAGE_BYTES_FOR_TEST: usize = 4 * 1024 * 1024;

#[test]
fn threads_and_followed_threads_parsing() {
    let f = fx();
    let single = serde_json::to_vec(&f["thread"]).unwrap();
    let t = Thread::from_json(&single).unwrap();
    assert_eq!(t.id, f["ids"]["root"]);
    assert_eq!(t.reply_count, 2);
    assert_eq!(t.unread_replies, 2);
    assert_eq!(t.unread_mentions, 1);
    assert!(t.is_following);
    assert_eq!(t.participants.len(), 1);
    assert_eq!(t.participants[0].id, U2);
    assert_eq!(t.participants[0].username, "bob_dev");
    assert_eq!(t.post.id, f["ids"]["root"]);

    let mut null_follow = f["thread"].clone();
    null_follow["is_following"] = Value::Null;
    assert!(
        !Thread::from_json(&serde_json::to_vec(&null_follow).unwrap())
            .unwrap()
            .is_following
    );

    for field in ["reply_count", "unread_replies", "unread_mentions"] {
        let mut bad = f["thread"].clone();
        bad[field] = json!(-1);
        assert_eq!(
            Thread::from_json(&serde_json::to_vec(&bad).unwrap()).unwrap_err(),
            E::InvalidInput
        );
    }

    let list =
        ThreadListResponse::from_json(&serde_json::to_vec(&f["thread_list_response"]).unwrap())
            .unwrap();
    assert_eq!(list.threads.len(), 1);
    assert_eq!(list.total, 1);
    assert_eq!(list.total_unread_threads, 1);
    assert_eq!(list.total_unread_mentions, 1);

    // 30 realistic threads with participants exceed 64 KiB but fit 2 MiB list bound -> OK
    let mut big_list = f["thread_list_response"].clone();
    let mut arr = Vec::new();
    let alpha = "ybndrfg8ejkmcpqxot1uwisza345h769";
    for i in 0..30 {
        let mut th = f["thread"].clone();
        let s = format!(
            "yyyyyyyyyyyyyyyyyyyyyyyy{}{}",
            &alpha[(i / 32)..(i / 32) + 1],
            &alpha[i % 32..(i % 32) + 1]
        );
        th["id"] = json!(s);
        th["post"]["id"] = json!(s);
        th["post"]["message"] = json!("x".repeat(2500));
        arr.push(th);
    }
    big_list["threads"] = json!(arr);
    let raw = serde_json::to_vec(&big_list).unwrap();
    assert!(
        raw.len() > MAX_JSON_BYTES,
        "expected >64 KiB thread list, got {}",
        raw.len()
    );
    assert!(raw.len() < 2 * 1024 * 1024);
    // All 30 IDs share prefix patterns but are unique by construction
    assert_eq!(
        ThreadListResponse::from_json(&raw).unwrap().threads.len(),
        30
    );

    let mut too_many = f["thread_list_response"].clone();
    too_many["threads"] = json!(vec![f["thread"].clone(); 101]);
    assert_eq!(
        ThreadListResponse::from_json(&serde_json::to_vec(&too_many).unwrap()).unwrap_err(),
        E::InputTooLarge {
            actual: 101,
            max: 100
        }
    );
    let mut bad_total = f["thread_list_response"].clone();
    bad_total["total"] = json!(-1);
    assert_eq!(
        ThreadListResponse::from_json(&serde_json::to_vec(&bad_total).unwrap()).unwrap_err(),
        E::InvalidInput
    );
}

#[test]
fn search_builders_and_page_pagination() {
    let body: Value =
        serde_json::from_str(&build_search_body("  alpha beta  ", -4, 500).unwrap()).unwrap();
    assert_eq!(body["terms"], "alpha beta");
    assert_eq!(body["page"], 0);
    assert_eq!(body["per_page"], 200);
    assert_eq!(body["is_or_search"], false);
    assert_eq!(body["time_zone_offset"], 0);
    assert_eq!(body["include_deleted_channels"], false);
    let def: Value =
        serde_json::from_str(&build_search_body("q", 3, DEFAULT_SEARCH_PER_PAGE).unwrap()).unwrap();
    assert_eq!(def["per_page"], 50);
    assert_eq!(def["page"], 3);

    assert_eq!(
        build_search_body("   ", 0, 50).unwrap_err(),
        E::InvalidInput
    );
    assert_eq!(
        build_search_body("a\nb", 0, 50).unwrap_err(),
        E::InvalidInput
    );
    assert!(build_search_body(&"é".repeat(256), 0, 50).is_ok());
    assert_eq!(
        build_search_body(&"é".repeat(257), 0, 50).unwrap_err(),
        E::InputTooLarge {
            actual: 257,
            max: 256
        }
    );
    // Plain substring semantics: operators are literal substrings, not rejected client-side
    assert!(build_search_body("in:town from:alice", 0, 50).is_ok());
    assert_eq!(
        team_search_path(TEAM).unwrap(),
        format!("/api/v4/teams/{TEAM}/posts/search")
    );

    let f = fx();
    let full = serde_json::to_vec(&f["search_response"]).unwrap();
    let p_full = SearchPostsPage::from_json(&full, 2).unwrap();
    assert!(p_full.has_more);
    assert_eq!(p_full.order.len(), 2);
    assert_eq!(p_full.posts.len(), 2);
    assert_eq!(
        p_full.order[0],
        f["search_response"]["order"][0].as_str().unwrap()
    );

    let p_more = SearchPostsPage::from_json(&full, 3).unwrap();
    assert!(!p_more.has_more);

    // Bound to per_page if server misbehaves and returns more than per_page
    let p_bounded = SearchPostsPage::from_json(&full, 1).unwrap();
    assert_eq!(p_bounded.order.len(), 1);
    assert_eq!(p_bounded.posts.len(), 1);

    assert!(SearchPostsPage::from_json(&full, 500).is_ok());
    assert!(SearchPostsPage::from_json(&vec![b'x'; 4 * 1024 * 1024 + 1], 50).is_err());
}

#[test]
fn reactions_validation_paths_and_parsing() {
    let body: Value =
        serde_json::from_str(&build_add_reaction_body(U2, UUID_1, "thumbsup").unwrap()).unwrap();
    assert_eq!(body["user_id"], U2);
    assert_eq!(body["post_id"], UUID_1_CANON);
    assert_eq!(body["emoji_name"], "thumbsup");
    assert!(build_add_reaction_body(U2, UUID_1, "🎉").is_ok());
    assert_eq!(
        build_add_reaction_body("me", UUID_1, "thumbsup").unwrap_err(),
        E::InvalidId
    );
    assert_eq!(
        build_add_reaction_body(U2, UUID_1, &"a".repeat(65)).unwrap_err(),
        E::InputTooLarge {
            actual: 65,
            max: 64
        }
    );
    assert!(build_add_reaction_body(U2, UUID_1, &"a".repeat(64)).is_ok());
    assert_eq!(
        build_add_reaction_body(U2, UUID_1, "thumb\nsup").unwrap_err(),
        E::InvalidInput
    );
    assert_eq!(
        build_add_reaction_body(U2, UUID_1, "  ").unwrap_err(),
        E::InvalidInput
    );

    assert_eq!(
        remove_reaction_path(UUID_1, "custom-emoji_+1").unwrap(),
        format!("/api/v4/users/me/posts/{UUID_1_CANON}/reactions/custom-emoji_+1")
    );
    for bad_emoji in [
        "",
        "a b",
        "a/b",
        "a?b",
        "a#b",
        "a%2Fb",
        "🎉",
        &"x".repeat(65),
        "a.b",
    ] {
        assert_eq!(
            remove_reaction_path(CH, bad_emoji).unwrap_err(),
            E::InvalidInput,
            "accepted {bad_emoji}"
        );
    }
    assert_eq!(remove_reaction_path("bad", "ok").unwrap_err(), E::InvalidId);
    assert_eq!(
        list_reactions_path(CH).unwrap(),
        format!("/api/v4/posts/{CH}/reactions")
    );

    let f = fx();
    let r = Reaction::from_json(&serde_json::to_vec(&f["reaction"]).unwrap()).unwrap();
    assert_eq!(r.emoji_name, "thumbsup");
    assert_eq!(r.channel_id, CH);
    assert_eq!(r.remote_id, "");
    let list = parse_reaction_list(&serde_json::to_vec(&f["reaction_list"]).unwrap()).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].post_id, f["ids"]["root"]);
    assert_eq!(parse_reaction_list(b"{}").unwrap_err(), E::InvalidJson);
}

#[test]
fn pin_status_ok_and_pinned_pages() {
    assert_eq!(
        pin_post_path(UUID_1).unwrap(),
        format!("/api/v4/posts/{UUID_1_CANON}/pin")
    );
    assert_eq!(
        unpin_post_path(UUID_1).unwrap(),
        format!("/api/v4/posts/{UUID_1_CANON}/unpin")
    );
    assert_eq!(
        pinned_posts_path(CH, 0, 500).unwrap(),
        format!("/api/v4/channels/{CH}/pinned?page=0&per_page=100")
    );
    assert_eq!(
        pinned_posts_path(CH, 2, 0).unwrap(),
        format!("/api/v4/channels/{CH}/pinned?page=2&per_page=1")
    );

    assert!(parse_status_ok(br#"{"status":"OK"}"#).is_ok());
    assert!(parse_status_ok(br#"{"status":"OK","extra":1}"#).is_ok());
    assert_eq!(
        parse_status_ok(br#"{"status":"ERROR"}"#).unwrap_err(),
        E::InvalidInput
    );
    assert_eq!(parse_status_ok(b"").unwrap_err(), E::EmptyInput);

    let f = fx();
    let page = PostPage::from_json(&serde_json::to_vec(&json!({
        "order": [f["thread_posts_page1"]["order"][0].as_str().unwrap()],
        "posts": {f["ids"]["root"].as_str().unwrap(): f["thread_posts_page1"]["posts"][f["ids"]["root"].as_str().unwrap()].clone()},
        "next_post_id": "", "prev_post_id": ""
    })).unwrap()).unwrap();
    assert_eq!(page.order.len(), 1);
    assert_eq!(
        page.posts[f["ids"]["root"].as_str().unwrap()]
            .file_ids
            .len(),
        1
    );
}

#[test]
fn status_and_preferences_bodies_and_merge() {
    for s in ["online", "away", "dnd", "offline"] {
        let v: Value = serde_json::from_str(&build_status_body(s, None).unwrap()).unwrap();
        assert_eq!(v["status"], s);
        assert!(v["user_id"].is_null());
    }
    for bad in ["Online", "busy", "", "online\n"] {
        assert_eq!(build_status_body(bad, None).unwrap_err(), E::InvalidInput);
    }
    let with_uid: Value =
        serde_json::from_str(&build_status_body("dnd", Some(UUID_1)).unwrap()).unwrap();
    assert_eq!(with_uid["user_id"], UUID_1_CANON);
    assert_eq!(
        build_status_body("online", Some("me")).unwrap_err(),
        E::InvalidId
    );
    assert_eq!(UPDATE_MY_STATUS_PATH, "/api/v4/users/me/status");
    assert_eq!(USER_PREFERENCES_PATH, "/api/v4/users/me/preferences");
    assert_eq!(PROFILE_PATCH_PATH, "/api/v4/users/me/patch");

    let pref: Value =
        serde_json::from_str(&build_push_preference_body(UUID_1, "mention").unwrap()).unwrap();
    assert_eq!(pref.as_array().unwrap().len(), 1);
    assert_eq!(pref[0]["user_id"], UUID_1_CANON);
    assert_eq!(pref[0]["category"], "notifications");
    assert_eq!(pref[0]["name"], "push");
    assert_eq!(pref[0]["value"], "mention");
    for good in ["all", "mention", "none"] {
        assert!(build_push_preference_body(U1, good).is_ok());
    }
    for bad in ["true", "false", "DEFAULT", ""] {
        assert_eq!(
            build_push_preference_body(U1, bad).unwrap_err(),
            E::InvalidInput
        );
    }
    assert_eq!(
        build_push_preference_body("me", "all").unwrap_err(),
        E::InvalidId
    );

    // Profile merge preserves untouched keys
    let cur = r#"{"desktop":"default","email":"true","push":"all","custom":"keep"}"#;
    let merged: Value = serde_json::from_str(
        &merge_profile_notify_props(cur, Some("mention"), None, None).unwrap(),
    )
    .unwrap();
    assert_eq!(merged["push"], "mention");
    assert_eq!(merged["desktop"], "default");
    assert_eq!(merged["email"], "true");
    assert_eq!(merged["custom"], "keep");
    assert_eq!(merged.as_object().unwrap().len(), 4);

    let patch: Value = serde_json::from_str(
        &build_profile_notify_props_patch(cur, None, Some("false"), Some("all")).unwrap(),
    )
    .unwrap();
    assert_eq!(patch.as_object().unwrap().len(), 1);
    let np = &patch["notify_props"];
    assert_eq!(np["push"], "all");
    assert_eq!(np["email"], "false");
    assert_eq!(np["desktop"], "all");
    assert_eq!(np["custom"], "keep");

    let empty_cur: Value =
        serde_json::from_str(&merge_profile_notify_props("", Some("none"), None, None).unwrap())
            .unwrap();
    assert_eq!(empty_cur.as_object().unwrap().len(), 1);
    assert_eq!(empty_cur["push"], "none");

    for (p, e, d) in [
        (Some("sometimes"), None, None),
        (None, Some("yes"), None),
        (None, None, Some("loud")),
    ] {
        assert_eq!(
            merge_profile_notify_props(cur, p, e, d).unwrap_err(),
            E::InvalidInput
        );
    }
    assert!(merge_profile_notify_props("[]", Some("all"), None, None).is_err());
    assert!(merge_profile_notify_props("null", None, None, None).is_err());
    assert!(merge_profile_notify_props("{broken", None, None, None).is_err());
    let big_obj = format!("{{\"k\":\"{}\"}}", "a".repeat(MAX_JSON_BYTES));
    assert!(matches!(
        merge_profile_notify_props(&big_obj, None, None, None),
        Err(E::InputTooLarge { .. })
    ));

    // Channel merge preserves mark_unread & desktop, body IS raw object
    let ccur = r#"{"desktop":"default","mark_unread":"all","push":"all"}"#;
    let cm: Value =
        serde_json::from_str(&merge_channel_notify_props(ccur, Some("none"), None).unwrap())
            .unwrap();
    assert_eq!(cm["push"], "none");
    assert_eq!(cm["mark_unread"], "all");
    assert_eq!(cm["desktop"], "default");
    assert!(cm.get("notify_props").is_none());
    let cm2: Value =
        serde_json::from_str(&merge_channel_notify_props(ccur, None, Some("mention")).unwrap())
            .unwrap();
    assert_eq!(cm2["mark_unread"], "mention");
    assert_eq!(cm2["push"], "all");
    assert_eq!(
        merge_channel_notify_props(ccur, Some("loud"), None).unwrap_err(),
        E::InvalidInput
    );
    assert_eq!(
        merge_channel_notify_props(ccur, None, Some("bad")).unwrap_err(),
        E::InvalidInput
    );
    assert_eq!(
        channel_notify_props_path(CH, "me").unwrap(),
        format!("/api/v4/channels/{CH}/members/me/notify_props")
    );
}

#[test]
fn attachment_validation_limits_and_safety() {
    let img_max = 10 * 1024 * 1024u64;
    let doc_max = 25 * 1024 * 1024u64;
    let zip_cap = 48 * 1024 * 1024u64;

    let cases = [
        ("image.png", img_max, "png", "image/png"),
        ("PHOTO.JPG", img_max, "jpg", "image/jpeg"),
        ("a/b/photo.JPEG", img_max, "jpeg", "image/jpeg"),
        ("C:\\Users\\me\\pic.GIF", img_max, "gif", "image/gif"),
        ("webp.webp", img_max, "webp", "image/webp"),
        ("doc.pdf", doc_max, "pdf", "application/pdf"),
        ("notes.txt", doc_max, "txt", "text/plain"),
        ("readme.md", doc_max, "md", "text/markdown"),
        ("archive.zip", zip_cap, "zip", "application/zip"),
    ];
    for (name, max, ext, mime) in cases {
        let ok = validate_attachment(name, max).unwrap();
        assert_eq!(ok.extension, ext);
        assert_eq!(ok.mime_type, mime);
        assert_eq!(ok.max_size_bytes, max);
        assert_eq!(ok.size_bytes, max);
        assert!(!ok.filename.contains('/') && !ok.filename.contains('\\'));
        assert_eq!(validate_attachment(name, 1).unwrap().size_bytes, 1);
        assert!(matches!(
            validate_attachment(name, max + 1),
            Err(E::InputTooLarge { .. })
        ));
    }

    let mark_name = format!("{MARK} bad.name!");
    let bad_names = [
        "",
        "a.svg",
        "x.exe",
        "a.docx",
        "a.xlsx",
        "a.pptx",
        "a.html",
        "a.mp4",
        "noext",
        ".png",
        "..png",
        ".hidden.png",
        "a.png.",
        "a..png",
        " .png",
        "a.png ",
        "dir/",
        "/path/",
        "..",
        "a\u{0}.png",
        "a\nb.png",
        "a\tb.png",
        "b.png\x7F",
        mark_name.as_str(),
    ];
    for name in bad_names {
        assert!(
            validate_attachment(name, 100).is_err(),
            "should reject {name:?}"
        );
    }
    // Overlong basename (>255 bytes) rejected even if path is short
    assert!(validate_attachment(&format!("{}.png", "a".repeat(252)), 100).is_err());
    assert!(validate_attachment(&format!("{}.png", "a".repeat(251)), 100).is_ok());

    assert_eq!(
        validate_attachment("ok.png", 0).unwrap_err(),
        E::InvalidInput
    );
    assert!(validate_upload_batch_bytes(MAX_UPLOAD_BATCH_FILE_BYTES).is_ok());
    assert_eq!(
        validate_upload_batch_bytes(MAX_UPLOAD_BATCH_FILE_BYTES + 1).unwrap_err(),
        E::InputTooLarge {
            actual: 48 * 1024 * 1024 + 1,
            max: 48 * 1024 * 1024
        }
    );
}

#[test]
fn file_info_upload_and_preview_policy_and_decode_plan() {
    let f = fx();
    let info = FileInfo::from_json(&serde_json::to_vec(&f["file_info"]).unwrap()).unwrap();
    assert_eq!(info.id, f["ids"]["file1"]);
    assert_eq!(info.post_id, "");
    assert_eq!(info.extension, "png");
    assert_eq!(info.mime_type, "image/png");
    assert_eq!(info.size, 12345);
    assert!(info.has_preview_image);

    let up =
        FileUploadResponse::from_json(&serde_json::to_vec(&f["file_upload_response"]).unwrap())
            .unwrap();
    assert_eq!(up.file_infos.len(), 1);
    assert_eq!(up.client_ids, vec!["c-123".to_owned()]);

    let mut too_many = f["file_upload_response"].clone();
    too_many["file_infos"] = json!(vec![f["file_info"].clone(); 11]);
    assert_eq!(
        FileUploadResponse::from_json(&serde_json::to_vec(&too_many).unwrap()).unwrap_err(),
        E::InputTooLarge {
            actual: 11,
            max: 10
        }
    );
    let mut neg_size = f["file_info"].clone();
    neg_size["size"] = json!(-5);
    assert_eq!(
        FileInfo::from_json(&serde_json::to_vec(&neg_size).unwrap()).unwrap_err(),
        E::InvalidInput
    );
    let mut bad_id = f["file_info"].clone();
    bad_id["id"] = json!("bad-id");
    assert_eq!(
        FileInfo::from_json(&serde_json::to_vec(&bad_id).unwrap()).unwrap_err(),
        E::InvalidId
    );

    // Preview decode plan
    for (w, h) in [(0, 500), (500, 0), (0, 0)] {
        let p = preview_decode_plan(w, h, 1024).unwrap();
        assert!(!p.can_decode);
        assert_eq!(
            (p.target_width, p.target_height, p.decoded_bytes),
            (0, 0, 0)
        );
    }
    assert_eq!(
        preview_decode_plan(-1, 5, 1024).unwrap_err(),
        E::InvalidInput
    );
    assert_eq!(
        preview_decode_plan(8193, 5, 1024).unwrap_err(),
        E::InputTooLarge {
            actual: 8193,
            max: 8192
        }
    );
    let small = preview_decode_plan(400, 300, 1024).unwrap();
    assert!(
        small.can_decode
            && small.sample_size == 1
            && small.target_width == 400
            && small.target_height == 300
    );

    for (w, h, target) in [
        (8192, 8192, 1024),
        (8192, 8192, 2048),
        (8000, 6000, 400),
        (6000, 8192, 1024),
    ] {
        let p = preview_decode_plan(w, h, target).unwrap();
        assert!(p.can_decode);
        assert!((p.sample_size as u64).is_power_of_two());
        assert!(p.target_width <= target && p.target_height <= target);
        assert!(p.decoded_bytes <= MAX_DECODED_RGBA_BYTES as i64);
        assert_eq!(p.decoded_bytes, p.target_width * p.target_height * 4);
    }
    assert_eq!(
        preview_decode_plan(8192, 8192, 2048).unwrap().decoded_bytes,
        (16 * 1024 * 1024) as i64
    );

    assert_eq!(file_preview_policy("image/jpeg"), "image");
    assert_eq!(file_preview_policy("image/png"), "image");
    assert_eq!(file_preview_policy("image/webp"), "image");
    assert_eq!(file_preview_policy("image/gif"), "image");
    assert_eq!(file_preview_policy("text/plain"), "text_metadata");
    for active in [
        "image/svg+xml",
        "text/html",
        "application/pdf",
        "text/markdown",
        "application/zip",
        "image/avif",
    ] {
        assert_eq!(file_preview_policy(active), "download_only");
    }

    let fid = f["ids"]["file1"].as_str().unwrap();
    assert_eq!(
        file_preview_path(fid).unwrap(),
        format!("/api/v4/files/{fid}/preview")
    );
    assert_eq!(
        file_thumbnail_path(fid).unwrap(),
        format!("/api/v4/files/{fid}/thumbnail")
    );
    assert_eq!(
        file_download_path(fid).unwrap(),
        format!("/api/v4/files/{fid}")
    );
    assert_eq!(
        file_info_path(fid).unwrap(),
        format!("/api/v4/files/{fid}/info")
    );
}

#[test]
fn capability_flags_and_error_id_extraction() {
    let f = fx();
    let bytes = serde_json::to_vec(&f["config_advanced"]).unwrap();
    let c = ClientCapabilities::from_json(&bytes).unwrap();
    assert!(c.file_upload_enabled());
    assert!(!c.file_download_enabled());
    assert!(c.status_enabled());
    assert!(c.reactions_enabled());
    assert_eq!(c.max_reactions_per_post(), 50);
    assert!(!c.post_search_negotiated());

    let mut v = f["config_advanced"].clone();
    v["EnableMobileFileDownload"] = json!("true");
    v["EnableMobileFileUpload"] = json!("false");
    v["EnableFile"] = json!("true");
    let c2 = ClientCapabilities::from_json(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert!(c2.file_download_enabled() && !c2.file_upload_enabled());

    v["EnableFile"] = json!(true); // boolean true must NOT count (exact string "true" only)
    v["EnableMobileFileUpload"] = json!("true");
    let c3 = ClientCapabilities::from_json(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert!(!c3.file_upload_enabled() && !c3.file_download_enabled());

    v["MaxReactionsPerPost"] = json!("0");
    assert_eq!(
        ClientCapabilities::from_json(&serde_json::to_vec(&v).unwrap())
            .unwrap()
            .max_reactions_per_post(),
        0
    );
    v["MaxReactionsPerPost"] = json!("999999");
    assert_eq!(
        ClientCapabilities::from_json(&serde_json::to_vec(&v).unwrap())
            .unwrap()
            .max_reactions_per_post(),
        50
    );
    assert!(matches!(
        ClientCapabilities::from_json(b"{}"),
        Err(CapabilityError::IncompatibleVersion)
    ));

    let nested = classify_status(
        400,
        None,
        None,
        br#"{"error":{"id":"err.nested.id","message":"secret"}}"#,
    )
    .unwrap_err();
    assert_eq!(nested.error_id.as_deref(), Some("err.nested.id"));
    assert!(!format!("{nested} {nested:?}").contains("secret"));
    let top_wins = classify_status(
        400,
        None,
        None,
        br#"{"id":"top.id","error":{"id":"err.nested"}}"#,
    )
    .unwrap_err();
    assert_eq!(top_wins.error_id.as_deref(), Some("top.id"));
    let bad_nested =
        classify_status(400, None, None, br#"{"error":{"id":"bad/id!"}}"#).unwrap_err();
    assert!(bad_nested.error_id.is_none());
    // Real backend AppError body (`error.code`/`message` without `id`) still classifies cleanly
    let app_err = classify_status(
        403,
        None,
        Some("1"),
        br#"{"error":{"code":"FORBIDDEN","message":"Forbidden"}}"#,
    )
    .unwrap_err();
    assert_eq!(app_err.kind, ApiErrorKind::Forbidden);
    assert!(app_err.error_id.is_none());

    assert!(classify_status(501, None, None, b"{}")
        .unwrap_err()
        .is_unsupported());
    assert!(classify_status(200, None, Some("unsupported"), b"")
        .unwrap_err()
        .is_unsupported());
    assert!(!classify_status(500, None, Some("1"), b"")
        .unwrap_err()
        .is_unsupported());
    assert!(!classify_status(404, None, None, b"{}")
        .unwrap_err()
        .is_unsupported());
}
