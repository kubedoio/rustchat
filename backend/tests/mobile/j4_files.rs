//! J4 file uploads: image preview metadata, route behavior, and channel
//! membership guards against the real backend and object storage.

use reqwest::StatusCode;
use rustchat::mattermost_compat::id::parse_mm_or_uuid;
use serde_json::{json, Value};

use crate::harness::{assert_no_extra_top_level_keys, assert_shape, fixture, TestApp};
use crate::support::{get_json, post_json, setup_journey, upload_png};

fn assert_post_metadata_has_file(post: &Value, file_id: &str, context: &str) {
    let files = post["metadata"]["files"]
        .as_array()
        .unwrap_or_else(|| panic!("{context}: post metadata.files must be an array: {post}"));
    assert!(
        files.iter().any(|file| file["id"] == file_id),
        "{context}: post metadata.files must contain {file_id}: {post}"
    );
}

async fn fetch_bytes(app: &TestApp, token: &str, path: &str) -> (StatusCode, String, Vec<u8>) {
    let response = app
        .api_client
        .get(format!("{}{}", app.address, path))
        .bearer_auth(token)
        .send()
        .await
        .unwrap_or_else(|err| panic!("GET {path}: {err}"));
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = response
        .bytes()
        .await
        .unwrap_or_else(|err| panic!("read body for {path}: {err}"))
        .to_vec();
    (status, content_type, bytes)
}

#[tokio::test]
async fn j4_upload_image_and_attach_preview_metadata() {
    let journey = setup_journey("J4 Files Preview").await;
    let upload_fixture = fixture("interactions.json", "file_upload_response");
    let file_info_fixture = fixture("interactions.json", "file_info_response");
    let post_fixture = fixture("interactions.json", "post_response");

    let (status, upload) = upload_png(
        &journey.app,
        &journey.token_a,
        &journey.channel.mm_id,
        "sample.png",
        2,
        3,
    )
    .await;
    assert_eq!(StatusCode::CREATED, status, "upload png: {upload}");
    assert_shape(&upload_fixture, &upload, "file_upload_response");
    assert_no_extra_top_level_keys(&upload_fixture, &upload, "file_upload_response");
    assert_eq!(upload["client_ids"], json!([]), "client_ids is an array");

    let infos = upload["file_infos"]
        .as_array()
        .unwrap_or_else(|| panic!("file_infos must be an array: {upload}"));
    assert_eq!(infos.len(), 1, "upload returns exactly one file info");
    let info = &infos[0];
    assert_shape(
        &file_info_fixture,
        info,
        "file_upload_response.file_infos[0]",
    );
    assert_eq!(info["user_id"], journey.user_a.mm_id);
    assert_eq!(info["channel_id"], journey.channel.mm_id);
    assert_eq!(info["post_id"], "");
    assert_eq!(info["name"], "sample.png");
    assert_eq!(info["extension"], "png");
    assert_eq!(info["mime_type"], "image/png");
    assert_eq!(info["width"], 2);
    assert_eq!(info["height"], 3);
    assert_eq!(info["has_preview_image"], true);
    assert!(
        info["size"].as_i64().unwrap_or(0) > 0,
        "uploaded file size is positive: {info}"
    );
    let file_id = info["id"].as_str().expect("uploaded file id").to_string();

    // Attach the uploaded file to a new post.
    let create_request = json!({
        "channel_id": journey.channel.mm_id,
        "message": "post with preview image",
        "file_ids": [file_id.clone()],
    });
    let (status, created_post) = post_json(
        &journey.app,
        &journey.token_a,
        "/api/v4/posts",
        &create_request,
    )
    .await;
    assert_eq!(
        StatusCode::OK,
        status,
        "create post with file: {created_post}"
    );
    assert_shape(&post_fixture, &created_post, "post_response");
    assert_eq!(created_post["file_ids"], json!([file_id.clone()]));
    assert_post_metadata_has_file(&created_post, &file_id, "create post response metadata");
    let post_id = created_post["id"]
        .as_str()
        .expect("created post id")
        .to_string();

    let (status, fetched_post) = get_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/posts/{post_id}"),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "GET post with file: {fetched_post}");
    assert_shape(&post_fixture, &fetched_post, "post_response");
    assert_eq!(fetched_post["file_ids"], json!([file_id.clone()]));
    assert_post_metadata_has_file(&fetched_post, &file_id, "GET post metadata");

    let (status, channel_posts) = get_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/channels/{}/posts", journey.channel.mm_id),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "GET channel posts: {channel_posts}");
    let list_fixture = fixture("interactions.json", "post_list_response");
    assert_shape(&list_fixture, &channel_posts, "channel post_list_response");
    let order = channel_posts["order"]
        .as_array()
        .unwrap_or_else(|| panic!("channel order must be an array: {channel_posts}"));
    assert!(
        order.iter().any(|id| id == post_id.as_str()),
        "channel history contains the attached post: {channel_posts}"
    );
    assert_post_metadata_has_file(
        &channel_posts["posts"][post_id.as_str()],
        &file_id,
        "channel posts history metadata",
    );

    // File info endpoint mirrors upload dimensions and preview availability.
    let (status, file_info) = get_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/files/{file_id}/info"),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "GET file info: {file_info}");
    assert_shape(&file_info_fixture, &file_info, "file_info_response");
    assert_no_extra_top_level_keys(&file_info_fixture, &file_info, "file_info_response");
    assert_eq!(file_info["id"], file_id);
    assert_eq!(file_info["user_id"], journey.user_a.mm_id);
    assert_eq!(file_info["post_id"], post_id);
    assert_eq!(file_info["channel_id"], journey.channel.mm_id);
    assert_eq!(file_info["name"], "sample.png");
    assert_eq!(file_info["extension"], "png");
    assert_eq!(file_info["mime_type"], "image/png");
    assert_eq!(file_info["width"], 2);
    assert_eq!(file_info["height"], 3);
    assert_eq!(file_info["has_preview_image"], true);

    // Preview and thumbnail are generated JPEG thumbnails.
    for route in ["preview", "thumbnail"] {
        let path = format!("/api/v4/files/{file_id}/{route}");
        let (status, content_type, bytes) =
            fetch_bytes(&journey.app, &journey.token_a, &path).await;
        assert_eq!(StatusCode::OK, status, "GET {route} should succeed");
        assert!(
            content_type.starts_with("image/jpeg"),
            "{route} content type is image/jpeg, got {content_type}"
        );
        assert!(!bytes.is_empty(), "{route} response body is nonempty");
    }

    // Original download preserves PNG bytes and content type.
    let original_path = format!("/api/v4/files/{file_id}");
    let (status, content_type, original_bytes) =
        fetch_bytes(&journey.app, &journey.token_a, &original_path).await;
    assert_eq!(StatusCode::OK, status, "GET original file should succeed");
    assert!(
        content_type.starts_with("image/png"),
        "original content type is image/png, got {content_type}"
    );
    assert!(
        original_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "original download carries PNG signature bytes (len={}, first bytes={:?})",
        original_bytes.len(),
        original_bytes.iter().take(16).copied().collect::<Vec<_>>()
    );

    // Link endpoint returns a relative, unsigned v4 file path.
    let (status, link_body) = get_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/files/{file_id}/link"),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "GET file link: {link_body}");
    let link_fixture = fixture("interactions.json", "file_link_response");
    assert_shape(&link_fixture, &link_body, "file_link_response");
    assert_no_extra_top_level_keys(&link_fixture, &link_body, "file_link_response");
    let link = link_body["link"]
        .as_str()
        .unwrap_or_else(|| panic!("file link is a string: {link_body}"));
    assert_eq!(link, format!("/api/v4/files/{file_id}"));
    assert!(
        link.starts_with("/api/v4/files/"),
        "link is relative: {link}"
    );
    let lower_link = link.to_ascii_lowercase();
    for forbidden in [
        "http",
        "?",
        "x-amz",
        "signature",
        "credential",
        "access_key",
    ] {
        assert!(
            !lower_link.contains(forbidden),
            "file link must not contain S3 credential/signature marker {forbidden}: {link}"
        );
    }

    // Every file route enforces channel membership for authenticated users.
    for path in [
        format!("/api/v4/files/{file_id}"),
        format!("/api/v4/files/{file_id}/info"),
        format!("/api/v4/files/{file_id}/preview"),
        format!("/api/v4/files/{file_id}/thumbnail"),
        format!("/api/v4/files/{file_id}/link"),
    ] {
        let (status, body) = get_json(&journey.app, &journey.token_outsider, &path).await;
        assert_eq!(
            StatusCode::FORBIDDEN,
            status,
            "outsider access to {path} must be forbidden: {body}"
        );
    }
}

#[tokio::test]
async fn j4_mobile_form_upload_requires_channel_membership() {
    let journey = setup_journey("J4 Files Membership").await;
    let channel_uuid =
        parse_mm_or_uuid(&journey.channel.mm_id).expect("channel mm id decodes to uuid");

    let files_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE uploader_id = $1")
        .bind(journey.outsider.id)
        .fetch_one(&journey.app.db_pool)
        .await
        .expect("count outsider files before upload");
    let posts_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM posts WHERE channel_id = $1")
        .bind(channel_uuid)
        .fetch_one(&journey.app.db_pool)
        .await
        .expect("count channel posts before upload");

    let (status, body) = upload_png(
        &journey.app,
        &journey.token_outsider,
        &journey.channel.mm_id,
        "outsider.png",
        2,
        3,
    )
    .await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        status,
        "outsider mobile form upload must be forbidden: {body}"
    );
    let message = body["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("forbidden upload response carries message: {body}"));
    assert!(
        message.to_ascii_lowercase().contains("not a member"),
        "upload denial explains channel membership: {body}"
    );

    let files_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE uploader_id = $1")
        .bind(journey.outsider.id)
        .fetch_one(&journey.app.db_pool)
        .await
        .expect("count outsider files after upload");
    let posts_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM posts WHERE channel_id = $1")
        .bind(channel_uuid)
        .fetch_one(&journey.app.db_pool)
        .await
        .expect("count channel posts after upload");
    assert_eq!(
        files_before, files_after,
        "rejected upload persists no file row"
    );
    assert_eq!(
        posts_before, posts_after,
        "rejected upload makes no post mutation"
    );

    let (status, channel_posts) = get_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/channels/{}/posts", journey.channel.mm_id),
    )
    .await;
    assert_eq!(
        StatusCode::OK,
        status,
        "member can still read channel posts: {channel_posts}"
    );
    let outsider_posts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM posts WHERE channel_id = $1 AND user_id = $2")
            .bind(channel_uuid)
            .bind(journey.outsider.id)
            .fetch_one(&journey.app.db_pool)
            .await
            .expect("count outsider posts in channel");
    assert_eq!(
        outsider_posts, 0,
        "outsider has no persisted posts in the channel"
    );
    let posts = channel_posts["posts"]
        .as_object()
        .unwrap_or_else(|| panic!("channel posts must be an object: {channel_posts}"));
    let outsider_mm_id = journey.outsider.mm_id.as_str();
    assert!(
        posts
            .values()
            .all(|post| post["user_id"].as_str() != Some(outsider_mm_id)),
        "no returned channel post is attributed to outsider: {channel_posts}"
    );
}
