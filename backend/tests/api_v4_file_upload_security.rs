//! Security regression tests for /api/v4/files upload authorization.
//!
//! Ensures that channel membership is validated before any file chunk is
//! buffered to disk, so unauthorized requests cannot force temp-file I/O.

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::parse_mm_or_uuid;
use serde_json::json;
use uuid::Uuid;

mod common;

struct TestContext {
    app: common::TestApp,
    token: String,
    user_uuid: Uuid,
    org_id: Uuid,
}

async fn setup_user() -> TestContext {
    let app = spawn_app().await;

    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind("File Security Org")
        .execute(&app.db_pool)
        .await
        .expect("Failed to create organization");

    let user_data = json!({
        "username": "filesecurity",
        "email": "filesecurity@example.com",
        "password": "Password123!",
        "display_name": "File Security",
        "org_id": org_id
    });

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&user_data)
        .send()
        .await
        .expect("Failed to register.");

    let login_data = json!({
        "login_id": "filesecurity@example.com",
        "password": "Password123!"
    });

    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&login_data)
        .send()
        .await
        .expect("Failed to execute request.");

    assert_eq!(200, response.status().as_u16());
    let token = response
        .headers()
        .get("Token")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let me_res = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {}", token))
        .send()
        .await
        .unwrap();
    let me_body: serde_json::Value = me_res.json().await.unwrap();
    let user_uuid = parse_mm_or_uuid(me_body["id"].as_str().unwrap()).unwrap();

    TestContext {
        app,
        token,
        user_uuid,
        org_id,
    }
}

async fn setup_team_channel(ctx: &TestContext) -> (Uuid, Uuid) {
    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) VALUES ($1, $2, 'secteam', 'Security Team', true)",
    )
    .bind(team_id)
    .bind(ctx.org_id)
    .execute(&ctx.app.db_pool)
    .await
    .unwrap();

    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(ctx.user_uuid)
        .execute(&ctx.app.db_pool)
        .await
        .unwrap();

    let channel_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, type) VALUES ($1, $2, 'secchannel', 'public')",
    )
    .bind(channel_id)
    .bind(team_id)
    .execute(&ctx.app.db_pool)
    .await
    .unwrap();

    sqlx::query("INSERT INTO channel_members (channel_id, user_id, role, notify_props) VALUES ($1, $2, 'member', '{}')")
        .bind(channel_id)
        .bind(ctx.user_uuid)
        .execute(&ctx.app.db_pool)
        .await
        .unwrap();

    (team_id, channel_id)
}

async fn register_intruder(ctx: &TestContext) -> String {
    let intruder_data = json!({
        "username": "fileintruder",
        "email": "fileintruder@example.com",
        "password": "Password123!",
        "display_name": "File Intruder",
        "org_id": ctx.org_id
    });

    ctx.app
        .api_client
        .post(format!("{}/api/v1/auth/register", ctx.app.address))
        .json(&intruder_data)
        .send()
        .await
        .unwrap();

    let login_res = ctx
        .app
        .api_client
        .post(format!("{}/api/v4/users/login", ctx.app.address))
        .json(&json!({
            "login_id": "fileintruder@example.com",
            "password": "Password123!"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(200, login_res.status().as_u16());

    login_res
        .headers()
        .get("Token")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn file_field_before_channel_id_form_field_does_not_buffer_for_non_member() {
    let ctx = setup_user().await;
    let (_team_id, channel_id) = setup_team_channel(&ctx).await;
    let intruder_token = register_intruder(&ctx).await;

    let part = reqwest::multipart::Part::bytes(b"sensitive data".to_vec())
        .file_name("secret.txt")
        .mime_str("text/plain")
        .unwrap();

    // Place the file field before channel_id in the multipart stream.
    let form = reqwest::multipart::Form::new()
        .part("files", part)
        .text("channel_id", channel_id.to_string());

    let upload_res = ctx
        .app
        .api_client
        .post(format!("{}/api/v4/files", ctx.app.address))
        .header("Authorization", format!("Bearer {}", intruder_token))
        .multipart(form)
        .send()
        .await
        .unwrap();

    // Must fail before buffering any file chunks to disk.
    assert_eq!(400, upload_res.status().as_u16());

    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE channel_id = $1 AND name = $2")
            .bind(channel_id)
            .bind("secret.txt")
            .fetch_one(&ctx.app.db_pool)
            .await
            .unwrap();
    assert_eq!(0, count);
}

#[tokio::test]
async fn upload_without_channel_id_is_rejected() {
    let ctx = setup_user().await;

    let part = reqwest::multipart::Part::bytes(b"orphan data".to_vec())
        .file_name("orphan.txt")
        .mime_str("text/plain")
        .unwrap();
    let form = reqwest::multipart::Form::new().part("files", part);

    let upload_res = ctx
        .app
        .api_client
        .post(format!("{}/api/v4/files", ctx.app.address))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .multipart(form)
        .send()
        .await
        .unwrap();

    assert_eq!(400, upload_res.status().as_u16());

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE name = $1")
        .bind("orphan.txt")
        .fetch_one(&ctx.app.db_pool)
        .await
        .unwrap();
    assert_eq!(0, count);
}

#[tokio::test]
async fn member_upload_with_channel_id_query_param_still_works() {
    let ctx = setup_user().await;
    let (_team_id, channel_id) = setup_team_channel(&ctx).await;

    let part = reqwest::multipart::Part::bytes(b"hello member".to_vec())
        .file_name("member.txt")
        .mime_str("text/plain")
        .unwrap();
    let form = reqwest::multipart::Form::new().part("files", part);

    let upload_res = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/files?channel_id={}",
            ctx.app.address, channel_id
        ))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .multipart(form)
        .send()
        .await
        .unwrap();

    let status = upload_res.status().as_u16();
    assert!(
        status == 200 || status == 201,
        "unexpected upload status: {}",
        status
    );

    let body: serde_json::Value = upload_res.json().await.unwrap();
    let file_id = body["file_infos"][0]["id"].as_str().unwrap();

    let info_res = ctx
        .app
        .api_client
        .get(format!("{}/api/v4/files/{}", ctx.app.address, file_id))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .send()
        .await
        .unwrap();
    assert!(info_res.status().is_redirection() || info_res.status().is_success());
}

#[tokio::test]
async fn non_member_upload_with_channel_id_query_param_is_rejected() {
    let ctx = setup_user().await;
    let (_team_id, channel_id) = setup_team_channel(&ctx).await;
    let intruder_token = register_intruder(&ctx).await;

    let part = reqwest::multipart::Part::bytes(b"private data".to_vec())
        .file_name("private.txt")
        .mime_str("text/plain")
        .unwrap();
    let form = reqwest::multipart::Form::new().part("files", part);

    let upload_res = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/files?channel_id={}",
            ctx.app.address, channel_id
        ))
        .header("Authorization", format!("Bearer {}", intruder_token))
        .multipart(form)
        .send()
        .await
        .unwrap();

    assert_eq!(403, upload_res.status().as_u16());

    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE channel_id = $1 AND name = $2")
            .bind(channel_id)
            .bind("private.txt")
            .fetch_one(&ctx.app.db_pool)
            .await
            .unwrap();
    assert_eq!(0, count);
}

#[tokio::test]
async fn live_upload_session_count_is_capped_per_user() {
    let ctx = setup_user().await;
    let (_team_id, channel_id) = setup_team_channel(&ctx).await;

    let create = |filename: String| {
        let body = json!({
            "channel_id": channel_id.to_string(),
            "filename": filename,
            "file_size": 1024_i64,
        });
        ctx.app
            .api_client
            .post(format!("{}/api/v4/uploads", ctx.app.address))
            .header("Authorization", format!("Bearer {}", ctx.token))
            .json(&body)
    };

    // Fill the user's live-session budget.
    for i in 0..rustchat::api::v4::uploads::MAX_LIVE_UPLOAD_SESSIONS_PER_USER {
        let res = create(format!("file{i}.txt")).send().await.unwrap();
        assert_eq!(
            201,
            res.status().as_u16(),
            "session {i} within the cap must be accepted"
        );
    }

    // The next session must be rejected without creating a row.
    let res = create("one-too-many.txt".to_string()).send().await.unwrap();
    assert_eq!(429, res.status().as_u16());

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM upload_sessions WHERE user_id = $1 AND expires_at > NOW()",
    )
    .bind(ctx.user_uuid)
    .fetch_one(&ctx.app.db_pool)
    .await
    .unwrap();
    assert_eq!(
        rustchat::api::v4::uploads::MAX_LIVE_UPLOAD_SESSIONS_PER_USER,
        count
    );
}

#[tokio::test]
async fn image_upload_sets_dimensions_and_serves_preview_and_thumbnail() {
    let ctx = setup_user().await;
    let (_team_id, channel_id) = setup_team_channel(&ctx).await;

    let image = image::RgbaImage::from_pixel(2, 3, image::Rgba([255, 0, 0, 255]));
    let mut png_bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png_bytes, image::ImageFormat::Png)
        .unwrap();
    let part = reqwest::multipart::Part::bytes(png_bytes.into_inner())
        .file_name("pixel.png")
        .mime_str("image/png")
        .unwrap();
    let form = reqwest::multipart::Form::new().part("files", part);

    let upload_res = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/files?channel_id={}",
            ctx.app.address, channel_id
        ))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert!(upload_res.status().is_success());
    let upload_body: serde_json::Value = upload_res.json().await.unwrap();
    let file_info = &upload_body["file_infos"][0];
    let file_id = file_info["id"].as_str().unwrap().to_string();
    assert_eq!(file_info["width"], 2);
    assert_eq!(file_info["height"], 3);
    assert_eq!(file_info["has_preview_image"], true);

    let info_res = ctx
        .app
        .api_client
        .get(format!("{}/api/v4/files/{}/info", ctx.app.address, file_id))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .send()
        .await
        .unwrap();
    assert_eq!(200, info_res.status().as_u16());
    let info: serde_json::Value = info_res.json().await.unwrap();
    assert_eq!(info["width"], 2);
    assert_eq!(info["height"], 3);
    assert_eq!(info["has_preview_image"], true);

    for suffix in ["preview", "thumbnail"] {
        let res = ctx
            .app
            .api_client
            .get(format!(
                "{}/api/v4/files/{}/{}",
                ctx.app.address, file_id, suffix
            ))
            .header("Authorization", format!("Bearer {}", ctx.token))
            .send()
            .await
            .unwrap();
        assert_eq!(200, res.status().as_u16(), "{suffix} should be available");
        assert_eq!(
            res.headers().get("content-type").unwrap().to_str().unwrap(),
            "image/jpeg"
        );
    }
}

#[tokio::test]
async fn oversized_image_dimensions_are_rejected_without_preview() {
    let ctx = setup_user().await;
    let (_team_id, channel_id) = setup_team_channel(&ctx).await;

    let image = image::RgbaImage::from_pixel(9000, 1, image::Rgba([255, 0, 0, 255]));
    let mut png_bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png_bytes, image::ImageFormat::Png)
        .unwrap();
    let part = reqwest::multipart::Part::bytes(png_bytes.into_inner())
        .file_name("wide.png")
        .mime_str("image/png")
        .unwrap();
    let form = reqwest::multipart::Form::new().part("files", part);
    let res = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/files?channel_id={}",
            ctx.app.address, channel_id
        ))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    let body: serde_json::Value = res.json().await.unwrap();
    let info = &body["file_infos"][0];
    assert_eq!(info["width"], 0);
    assert_eq!(info["height"], 0);
    assert_eq!(info["has_preview_image"], false);
}

async fn register_named_user(ctx: &TestContext, username: &str) -> String {
    let email = format!("{username}@example.com");
    ctx.app
        .api_client
        .post(format!("{}/api/v1/auth/register", ctx.app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": "Password123!",
            "display_name": username,
            "org_id": ctx.org_id,
        }))
        .send()
        .await
        .expect("register user")
        .error_for_status()
        .expect("registration should succeed");

    let login = ctx
        .app
        .api_client
        .post(format!("{}/api/v4/users/login", ctx.app.address))
        .json(&json!({"login_id": email, "password": "Password123!"}))
        .send()
        .await
        .expect("login user")
        .error_for_status()
        .expect("login should succeed");
    login
        .headers()
        .get("Token")
        .and_then(|v| v.to_str().ok())
        .expect("token header")
        .to_string()
}

#[tokio::test]
async fn v1_upload_without_channel_id_is_rejected() {
    let ctx = setup_user().await;

    let part = reqwest::multipart::Part::bytes(b"orphan legacy data".to_vec())
        .file_name("orphan-v1.txt")
        .mime_str("text/plain")
        .unwrap();
    let form = reqwest::multipart::Form::new().part("file", part);

    let upload_res = ctx
        .app
        .api_client
        .post(format!("{}/api/v1/files", ctx.app.address))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(400, upload_res.status().as_u16());

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE name = $1")
        .bind("orphan-v1.txt")
        .fetch_one(&ctx.app.db_pool)
        .await
        .unwrap();
    assert_eq!(0, count);
}

#[tokio::test]
async fn channel_less_files_are_owner_and_admin_only_and_documents_download_as_attachments() {
    let ctx = setup_user().await;
    let intruder_token = register_named_user(&ctx, "legacyintruder").await;
    register_named_user(&ctx, "legacyadmin").await;
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE username = 'legacyadmin'")
        .execute(&ctx.app.db_pool)
        .await
        .unwrap();
    // Re-login after the role update so the token carries the admin role.
    let admin_login = ctx
        .app
        .api_client
        .post(format!("{}/api/v4/users/login", ctx.app.address))
        .json(&json!({
            "login_id": "legacyadmin@example.com",
            "password": "Password123!",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(200, admin_login.status().as_u16());
    let admin_token = admin_login
        .headers()
        .get("Token")
        .and_then(|v| v.to_str().ok())
        .expect("admin token")
        .to_string();

    let file_id = Uuid::new_v4();
    let key = format!("files/{}/{}", ctx.user_uuid, file_id);
    ctx.app
        .state
        .s3_client
        .upload(&key, b"legacy secret".to_vec(), "text/plain")
        .await
        .expect("seed legacy object");
    sqlx::query(
        "INSERT INTO files (id, uploader_id, channel_id, name, key, mime_type, size) \
         VALUES ($1, $2, NULL, $3, $4, 'text/plain', $5)",
    )
    .bind(file_id)
    .bind(ctx.user_uuid)
    .bind("legacy.txt")
    .bind(&key)
    .bind("legacy secret".len() as i64)
    .execute(&ctx.app.db_pool)
    .await
    .unwrap();
    let file_mm = rustchat::mattermost_compat::id::encode_mm_id(file_id);

    // Owner can read the channel-less file; non-image documents are attachments.
    let owner_res = ctx
        .app
        .api_client
        .get(format!("{}/api/v4/files/{}", ctx.app.address, file_mm))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .send()
        .await
        .unwrap();
    assert_eq!(200, owner_res.status().as_u16());
    let disposition = owner_res
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        disposition.starts_with("attachment;"),
        "untrusted document should be served as attachment, got {disposition:?}"
    );
    assert_eq!(owner_res.bytes().await.unwrap().as_ref(), b"legacy secret");

    // Unrelated authenticated users cannot read it through v4 or v1 routes.
    for path in [
        format!("/api/v4/files/{}", file_mm),
        format!("/api/v4/files/{}/info", file_mm),
        format!("/api/v1/files/{}", file_id),
        format!("/api/v1/files/{}/download", file_id),
        format!("/api/v1/files/{}/content", file_id),
    ] {
        let res = ctx
            .app
            .api_client
            .get(format!("{}{}", ctx.app.address, path))
            .header("Authorization", format!("Bearer {intruder_token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            403,
            res.status().as_u16(),
            "unrelated user must be denied {path}"
        );
    }

    let denied_audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_logs WHERE action = 'file.download_denied' AND target_id = $1",
    )
    .bind(file_id)
    .fetch_one(&ctx.app.db_pool)
    .await
    .unwrap();
    assert!(
        denied_audits >= 1,
        "denied download should be audited, found {denied_audits} rows"
    );

    // Global admins retain access to owner-scoped legacy files.
    let admin_v4 = ctx
        .app
        .api_client
        .get(format!("{}/api/v4/files/{}", ctx.app.address, file_mm))
        .header("Authorization", format!("Bearer {admin_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(200, admin_v4.status().as_u16());
    let admin_v1 = ctx
        .app
        .api_client
        .get(format!(
            "{}/api/v1/files/{}/content",
            ctx.app.address, file_id
        ))
        .header("Authorization", format!("Bearer {admin_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(200, admin_v1.status().as_u16());
}

#[tokio::test]
async fn small_multipart_uploads_roundtrip_exact_bytes_v4_and_v1() {
    let ctx = setup_user().await;
    let (_team_id, channel_id) = setup_team_channel(&ctx).await;
    let channel_id = channel_id.to_string();

    // 24 concurrent v4 uploads mixing tiny .txt and valid PNG single-chunk payloads
    let mut v4_tasks = tokio::task::JoinSet::new();
    for i in 0..24u8 {
        let (filename, mime, payload): (String, &str, Vec<u8>) = if i % 6 == 0 {
            let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([i, 100, 50, 255]));
            let mut buf = std::io::Cursor::new(Vec::new());
            image.write_to(&mut buf, image::ImageFormat::Png).unwrap();
            (format!("flush-{i}.png"), "image/png", buf.into_inner())
        } else {
            let text = format!("payload-{i}-{}", Uuid::new_v4()).repeat(6);
            (format!("flush-{i}.txt"), "text/plain", text.into_bytes())
        };

        let client = ctx.app.api_client.clone();
        let address = ctx.app.address.clone();
        let token = ctx.token.clone();
        let channel_id = channel_id.clone();

        v4_tasks.spawn(async move {
            let part = reqwest::multipart::Part::bytes(payload.clone())
                .file_name(filename)
                .mime_str(mime)
                .unwrap();
            let form = reqwest::multipart::Form::new()
                .text("channel_id", channel_id)
                .part("files", part);
            let upload_res = client
                .post(format!("{address}/api/v4/files"))
                .bearer_auth(&token)
                .multipart(form)
                .send()
                .await
                .unwrap();
            assert_eq!(
                201,
                upload_res.status().as_u16(),
                "v4 upload failed: {:?}",
                upload_res.text().await
            );
            let body: serde_json::Value = upload_res.json().await.unwrap();
            let file_id = body["file_infos"][0]["id"].as_str().unwrap().to_string();

            let download_res = client
                .get(format!("{address}/api/v4/files/{file_id}"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap();
            assert_eq!(200, download_res.status().as_u16());
            let downloaded = download_res.bytes().await.unwrap();
            assert!(!downloaded.is_empty(), "downloaded file must not be empty");
            assert_eq!(
                downloaded.as_ref(),
                payload.as_slice(),
                "v4 original download bytes must exactly match uploaded payload"
            );
        });
    }
    while let Some(joined) = v4_tasks.join_next().await {
        joined.expect("v4 upload task should not panic");
    }

    // 16 concurrent v1 uploads with multipart field name "file"
    let mut v1_tasks = tokio::task::JoinSet::new();
    for i in 0..16 {
        let payload = format!("v1-payload-{i}-{}", Uuid::new_v4())
            .repeat(5)
            .into_bytes();
        let client = ctx.app.api_client.clone();
        let address = ctx.app.address.clone();
        let token = ctx.token.clone();
        let channel_id = channel_id.clone();

        v1_tasks.spawn(async move {
            let part = reqwest::multipart::Part::bytes(payload.clone())
                .file_name(format!("v1-flush-{i}.txt"))
                .mime_str("text/plain")
                .unwrap();
            let form = reqwest::multipart::Form::new().part("file", part);
            let upload_res = client
                .post(format!("{address}/api/v1/files?channel_id={channel_id}"))
                .bearer_auth(&token)
                .multipart(form)
                .send()
                .await
                .unwrap();
            assert_eq!(200, upload_res.status().as_u16());
            let body: serde_json::Value = upload_res.json().await.unwrap();
            let file_id = body["id"].as_str().unwrap().to_string();

            let download_res = client
                .get(format!("{address}/api/v1/files/{file_id}/content"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap();
            assert_eq!(200, download_res.status().as_u16());
            let downloaded = download_res.bytes().await.unwrap();
            assert!(
                !downloaded.is_empty(),
                "v1 downloaded file must not be empty"
            );
            assert_eq!(
                downloaded.as_ref(),
                payload.as_slice(),
                "v1 original download bytes must exactly match uploaded payload"
            );
        });
    }
    while let Some(joined) = v1_tasks.join_next().await {
        joined.expect("v1 upload task should not panic");
    }
}
