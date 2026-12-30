use rustchat_lite_ffi::{advanced_ffi::*, FfiError};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("../../core/tests/fixtures/advanced.json");
const CH: &str = "huoo8q3h13ntfy8shhtm5amtwo";
const U1: &str = "q5ozsccp1jyotk5sg8izac69cc";
const U2: &str = "6ri3pmiusb8wfk44gpicmqb9oc";
const TEAM: &str = "b1698bmuqtr9jbi58mo5u1y4ao";
const MARK: &str = "FFIMARKER777";

fn fx() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn vec_json(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}

#[test]
fn threads_ffi_paths_builders_and_records() {
    let f = fx();
    let root = f["ids"]["root"].as_str().unwrap();
    assert_eq!(reply_post_path(), "/api/v4/posts");
    let body = build_reply_body(
        CH.into(),
        "reply".into(),
        root.into(),
        vec![U2.into()],
        None,
    )
    .unwrap();
    assert!(body.contains("\"root_id\":\"") && body.contains("\"file_ids\""));
    assert_eq!(
        build_reply_body(CH.into(), "x".into(), "".into(), vec![], None),
        Err(FfiError::InvalidInput)
    );
    assert_eq!(
        build_reply_body("bad".into(), "x".into(), root.into(), vec![], None),
        Err(FfiError::InvalidId)
    );

    let path = thread_posts_path(root.into(), 500, None).unwrap();
    assert_eq!(path, format!("/api/v4/posts/{root}/thread?limit=100"));
    let page = parse_thread_posts_page(vec_json(&f["thread_posts_page2_dedup"])).unwrap();
    assert_eq!(page.root.id, root);
    assert_eq!(page.order.len(), 3);
    assert_eq!(page.ordered_posts.len(), 3);
    assert_eq!(page.replies.len(), 2);
    assert_eq!(page.ordered_posts[0].id, root);
    assert_eq!(page.root.file_ids.len(), 1);
    assert!(page.next_cursor.is_none());
    assert_eq!(
        parse_thread_posts_page(b"{".to_vec()),
        Err(FfiError::InvalidJson)
    );
    assert_eq!(
        parse_thread_posts_page(Vec::new()),
        Err(FfiError::InvalidInput)
    );
    assert_eq!(
        parse_thread_posts_page(vec![b' '; 4 * 1024 * 1024 + 1]),
        Err(FfiError::InputTooLarge)
    );

    assert_eq!(
        followed_threads_path("me".into(), TEAM.into(), 0, 25, false).unwrap(),
        format!("/api/v4/users/me/teams/{TEAM}/threads?page=0&per_page=25&unread=false")
    );
    let tl = parse_thread_list(vec_json(&f["thread_list_response"])).unwrap();
    assert_eq!(tl.threads.len(), 1);
    assert_eq!(tl.threads[0].participants[0].id, U2);
    assert_eq!(tl.threads[0].post.id, root);
    let t = parse_thread(vec_json(&f["thread"])).unwrap();
    assert_eq!(t.id, tl.threads[0].id);

    let fol = thread_following_path("me".into(), TEAM.into(), root.into()).unwrap();
    assert_eq!(
        thread_following_path("me".into(), TEAM.into(), root.into()).unwrap(),
        fol
    );
    assert!(thread_mark_read_path("me".into(), TEAM.into(), root.into(), 12345).is_ok());
    assert_eq!(
        thread_mark_read_path("me".into(), TEAM.into(), root.into(), -1),
        Err(FfiError::InvalidInput)
    );
    assert_eq!(
        thread_following_path("me/../x".into(), TEAM.into(), root.into()),
        Err(FfiError::InvalidId)
    );
}

#[test]
fn search_reactions_pins_status_prefs_ffi() {
    let f = fx();
    let search_body: Value =
        serde_json::from_str(&build_search_body("hello".into(), 0, 50).unwrap()).unwrap();
    assert_eq!(search_body["terms"], "hello");
    assert_eq!(search_body["per_page"], 50);
    assert_eq!(
        build_search_body("   ".into(), 0, 50),
        Err(FfiError::InvalidInput)
    );
    assert!(
        parse_search_posts_page(vec_json(&f["search_response"]), 2)
            .unwrap()
            .has_more
    );
    let sp = parse_search_posts_page(vec_json(&f["search_response"]), 50).unwrap();
    assert!(!sp.has_more);
    assert_eq!(sp.posts.len(), 2);
    assert_eq!(sp.order[0], sp.posts[0].id);

    assert_eq!(add_reaction_path(), "/api/v4/reactions");
    assert!(build_add_reaction_body(U2.into(), CH.into(), "thumbsup".into()).is_ok());
    assert_eq!(
        build_add_reaction_body("me".into(), CH.into(), "thumbsup".into()),
        Err(FfiError::InvalidId)
    );
    assert_eq!(
        remove_reaction_path(CH.into(), "a/b".into()),
        Err(FfiError::InvalidInput)
    );
    let rxn = parse_reaction(vec_json(&f["reaction"])).unwrap();
    assert_eq!(rxn.emoji_name, "thumbsup");
    assert_eq!(
        parse_reaction_list(vec_json(&f["reaction_list"]))
            .unwrap()
            .len(),
        1
    );

    assert!(pin_post_path(CH.into()).is_ok());
    assert!(unpin_post_path(CH.into()).is_ok());
    assert!(pinned_posts_path(CH.into(), 0, 200).is_ok());
    assert!(parse_status_ok(br#"{"status":"OK"}"#.to_vec()).is_ok());
    assert_eq!(
        parse_status_ok(br#"{"status":"NO"}"#.to_vec()),
        Err(FfiError::InvalidInput)
    );

    assert_eq!(update_my_status_path(), "/api/v4/users/me/status");
    assert!(build_status_body("away".into(), None).is_ok());
    assert_eq!(
        build_status_body("busy".into(), None),
        Err(FfiError::InvalidInput)
    );
    let us = parse_user_status(vec_json(&f["status_response"])).unwrap();
    assert_eq!(us.status, "away");
    assert!(us.manual);

    assert_eq!(user_preferences_path(), "/api/v4/users/me/preferences");
    assert!(build_push_preference_body(U1.into(), "none".into()).is_ok());
    assert_eq!(
        build_push_preference_body(U1.into(), "bad".into()),
        Err(FfiError::InvalidInput)
    );
    assert_eq!(profile_patch_path(), "/api/v4/users/me/patch");

    let cur = r#"{"desktop":"default","email":"true","push":"all"}"#.to_owned();
    let merged: Value = serde_json::from_str(
        &merge_profile_notify_props(cur.clone(), Some("none".into()), None, None).unwrap(),
    )
    .unwrap();
    assert_eq!(merged["desktop"], "default");
    assert_eq!(merged["push"], "none");
    let patch: Value = serde_json::from_str(
        &build_profile_notify_props_patch(cur.clone(), None, Some("false".into()), None).unwrap(),
    )
    .unwrap();
    assert_eq!(patch["notify_props"]["email"], "false");
    assert_eq!(patch["notify_props"]["push"], "all");

    let cm: Value =
        serde_json::from_str(&merge_channel_notify_props(cur, Some("all".into()), None).unwrap())
            .unwrap();
    assert_eq!(cm["mark_unread"], Value::Null);
    assert_eq!(cm["desktop"], "default");
    assert!(channel_notify_props_path(CH.into(), "me".into()).is_ok());

    let bad = format!("{MARK}.png\n");
    let e = validate_attachment(bad, 100).unwrap_err();
    assert_eq!(e, FfiError::InvalidInput);
    assert!(!format!("{e}").contains(MARK));
}

#[test]
fn files_capabilities_and_unsupported_ffi() {
    let f = fx();
    let att = validate_attachment("dir/photo.PNG".into(), 1024).unwrap();
    assert_eq!(att.filename, "photo.PNG");
    assert_eq!(att.extension, "png");
    assert_eq!(att.mime_type, "image/png");
    assert_eq!(att.size_bytes, 1024);
    assert_eq!(att.max_size_bytes, 10 * 1024 * 1024);
    assert_eq!(
        validate_attachment("x.png".into(), -1),
        Err(FfiError::InvalidInput)
    );
    assert_eq!(
        validate_attachment("x.svg".into(), 100),
        Err(FfiError::InvalidInput)
    );
    assert_eq!(
        validate_attachment("x.zip".into(), 49 * 1024 * 1024),
        Err(FfiError::InputTooLarge)
    );
    assert!(validate_upload_batch_bytes(48 * 1024 * 1024).is_ok());
    assert_eq!(
        validate_upload_batch_bytes(48 * 1024 * 1024 + 1),
        Err(FfiError::InputTooLarge)
    );

    let fi = parse_file_info(vec_json(&f["file_info"])).unwrap();
    assert_eq!(fi.extension, "png");
    let up = parse_file_upload_response(vec_json(&f["file_upload_response"])).unwrap();
    assert_eq!(up.file_infos.len(), 1);
    assert_eq!(up.client_ids[0], "c-123");

    let zero = preview_decode_plan(0, 10, 1024).unwrap();
    assert!(!zero.can_decode);
    let big = preview_decode_plan(8192, 8192, 1024).unwrap();
    assert!(big.can_decode && big.decoded_bytes <= 16 * 1024 * 1024);
    assert_eq!(
        preview_decode_plan(9000, 10, 1024),
        Err(FfiError::InputTooLarge)
    );
    assert_eq!(
        preview_decode_plan(-5, 10, 1024),
        Err(FfiError::InvalidInput)
    );

    assert_eq!(file_preview_policy("image/gif".into()), "image");
    assert_eq!(file_preview_policy("image/svg+xml".into()), "download_only");
    let fid = f["ids"]["file1"].as_str().unwrap();
    assert_eq!(
        file_preview_path(fid.into()).unwrap(),
        format!("/api/v4/files/{fid}/preview")
    );
    assert_eq!(
        file_thumbnail_path(fid.into()).unwrap(),
        format!("/api/v4/files/{fid}/thumbnail")
    );
    assert_eq!(
        file_download_path(fid.into()).unwrap(),
        format!("/api/v4/files/{fid}")
    );
    assert!(file_info_path(fid.into()).is_ok());

    let caps = parse_advanced_capabilities(vec_json(&f["config_advanced"])).unwrap();
    assert!(caps.file_upload && !caps.file_download && caps.user_statuses && caps.reactions);
    assert_eq!(caps.max_reactions_per_post, 50);
    assert!(!caps.post_search_negotiated);
    assert_eq!(
        parse_advanced_capabilities(json!({"Version": "9.4.0"}).to_string().into_bytes()),
        Err(FfiError::InvalidInput)
    );

    assert!(is_unsupported_api_error(501, None));
    assert!(is_unsupported_api_error(200, Some("unsupported".into())));
    assert!(is_unsupported_api_error(
        400,
        Some("x-mm, Unsupported".into())
    ));
    assert!(!is_unsupported_api_error(200, Some("1".into())));
    assert!(!is_unsupported_api_error(403, None));
    assert!(!is_unsupported_api_error(70000, None));
}

#[test]
fn non_leaking_error_debug_and_display() {
    let bad = format!("{{\"id\":\"bad\",\"message\":\"{MARK}\"}}");
    let err = parse_reaction(bad.into_bytes()).unwrap_err();
    assert!(!format!("{err:?} {err}").contains(MARK));
    let search_err = build_search_body(format!("{MARK}\nx"), 0, 50).unwrap_err();
    assert!(!format!("{search_err:?} {search_err}").contains(MARK));
}
