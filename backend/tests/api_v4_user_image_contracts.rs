#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for the Mattermost v4 user image routes:
//!
//! - `GET /users/{user_id}/image`
//! - `GET /users/{user_id}/image/default`
//! - `POST /users/{user_id}/image`
//!
//! The uploaded fixture is a distinct 2x2 PNG so a missing storage write can
//! never be masked by the built-in 1x1 fallback. Documented divergences are
//! pinned as RustChat behaves today: upload is self-only even for a system
//! admin, undecodable bytes are stored and served as `image/png`, oversized
//! bodies return 400, and an unknown user returns the default image with 200.

use crate::common::spawn_app;
use reqwest::multipart::{Form, Part};
use rustchat::constants::MAX_IMAGE_SIZE;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

/// The 1x1 transparent PNG used by the fallback branch in `users/media.rs`.
const PNG_FALLBACK: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 0, 1, 0, 0, 5, 0, 1, 13, 10,
    45, 180, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

/// A valid 2x2 RGB PNG with different bytes and dimensions from the fallback.
const PNG_2X2: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 2, 0,
    0, 0, 253, 212, 154, 115, 0, 0, 0, 20, 73, 68, 65, 84, 120, 218, 99, 248, 207, 192, 192, 0,
    194, 12, 255, 255, 255, 103, 0, 0, 30, 239, 4, 252, 115, 28, 83, 204, 0, 0, 0, 0, 73, 69, 78,
    68, 174, 66, 96, 130,
];

struct Auth {
    access: String,
    subject: Uuid,
}

fn bearer(auth: &Auth) -> String {
    format!("Bearer {}", auth.access)
}

async fn register(
    app: &common::TestApp,
    org: Uuid,
    username: &str,
    email: &str,
    role: &str,
) -> Auth {
    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": "Password123!",
            "display_name": username,
            "org_id": org
        }))
        .send()
        .await
        .expect("failed to register user");

    let subject: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(email)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to look up registered user");
    if role != "member" {
        sqlx::query("UPDATE users SET role = $1 WHERE id = $2")
            .bind(role)
            .bind(subject)
            .execute(&app.db_pool)
            .await
            .expect("failed to set user role");
    }

    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": "Password123!"}))
        .send()
        .await
        .expect("failed to log in");
    assert_eq!(200, response.status().as_u16());
    let access = response
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("Token header should be ASCII")
        .to_string();
    Auth { access, subject }
}

/// Fresh database and three accounts: one system admin, two plain members.
async fn fixture() -> (common::TestApp, Auth, Auth, Auth) {
    let app = spawn_app().await;
    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind("Image Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let root = register(&app, org, "imgroot", "imgroot@example.com", "system_admin").await;
    let member = register(&app, org, "imgmember", "imgmember@example.com", "member").await;
    let target = register(&app, org, "imgtarget", "imgtarget@example.com", "member").await;
    (app, root, member, target)
}

fn image_form(bytes: &[u8]) -> Form {
    Form::new().part(
        "image",
        Part::bytes(bytes.to_vec())
            .file_name("avatar.png")
            .mime_str("image/png")
            .expect("image/png is a valid MIME type"),
    )
}

async fn upload(
    app: &common::TestApp,
    path_user: &str,
    auth: &Auth,
    bytes: &[u8],
) -> reqwest::Response {
    app.api_client
        .post(format!("{}/api/v4/users/{}/image", app.address, path_user))
        .header("Authorization", bearer(auth))
        .multipart(image_form(bytes))
        .send()
        .await
        .expect("failed to upload user image")
}

async fn fetch_image(app: &common::TestApp, path: &str, auth: &Auth) -> (u16, String, Vec<u8>) {
    let response = app
        .api_client
        .get(format!("{}/api/v4{}", app.address, path))
        .header("Authorization", bearer(auth))
        .send()
        .await
        .expect("failed to fetch user image");
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = response
        .bytes()
        .await
        .expect("failed to read image bytes")
        .to_vec();
    (status, content_type, bytes)
}

async fn avatar_url(app: &common::TestApp, user_id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT avatar_url FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read avatar_url")
}

#[tokio::test]
async fn default_user_image_contract() {
    let (app, _, member, _) = fixture().await;
    let member_mm = encode_mm_id(member.subject);
    let unknown_mm = encode_mm_id(Uuid::new_v4());
    assert_ne!(PNG_FALLBACK, PNG_2X2, "fixtures must differ");

    // No avatar exists yet, so both read routes return the built-in fallback.
    for path in [
        format!("/users/{member_mm}/image"),
        format!("/users/{member_mm}/image/default"),
    ] {
        let (status, content_type, bytes) = fetch_image(&app, &path, &member).await;
        assert_eq!(status, 200);
        assert_eq!(content_type, "image/png");
        assert_eq!(bytes, PNG_FALLBACK, "default image before any upload");
    }

    // Divergence: an unknown user id still yields the default image with 200;
    // Mattermost returns 404 after its user lookup. Pinned as-is.
    for path in [
        format!("/users/{unknown_mm}/image"),
        format!("/users/{unknown_mm}/image/default"),
    ] {
        let (status, content_type, bytes) = fetch_image(&app, &path, &member).await;
        assert_eq!(status, 200);
        assert_eq!(content_type, "image/png");
        assert_eq!(bytes, PNG_FALLBACK);
    }
}

#[tokio::test]
async fn upload_user_image_round_trip_contract() {
    let (app, root, member, target) = fixture().await;
    let member_mm = encode_mm_id(member.subject);
    let target_mm = encode_mm_id(target.subject);

    // A multipart body without an image field is rejected.
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/{member_mm}/image", app.address))
        .header("Authorization", bearer(&member))
        .multipart(Form::new().text("note", "not an image"))
        .send()
        .await
        .expect("failed to send request without an image field");
    assert_eq!(400, response.status().as_u16());

    // A plain member cannot upload another user's image.
    let response = upload(&app, &target_mm, &member, PNG_2X2).await;
    assert_eq!(403, response.status().as_u16());
    assert!(avatar_url(&app, target.subject).await.is_none());

    // Divergence: RustChat is self-only even for SYSTEM_MANAGE, while
    // Mattermost permits edit_other_users. Pinned as-is.
    let response = upload(&app, &target_mm, &root, PNG_2X2).await;
    assert_eq!(403, response.status().as_u16());
    assert!(avatar_url(&app, target.subject).await.is_none());

    // The caller uploads their own distinct PNG.
    let response = upload(&app, &member_mm, &member, PNG_2X2).await;
    assert_eq!(200, response.status().as_u16());
    let body: Value = response.json().await.expect("invalid upload body");
    assert_eq!(body, json!({"status": "OK"}));
    let expected = format!("/api/v4/users/{member_mm}/image");
    assert_eq!(
        avatar_url(&app, member.subject).await.as_deref(),
        Some(expected.as_str())
    );

    // The stored bytes and content type round-trip exactly for the owner and
    // for another authenticated user.
    for auth in [&member, &target] {
        let path = format!("/users/{member_mm}/image");
        let (status, content_type, bytes) = fetch_image(&app, &path, auth).await;
        assert_eq!(status, 200);
        assert_eq!(content_type, "image/png");
        assert_eq!(bytes, PNG_2X2, "uploaded image round-trips byte-for-byte");
        assert_ne!(bytes, PNG_FALLBACK);
    }

    // Divergence: `/image/default` aliases the current image handler and
    // returns the uploaded avatar; Mattermost always generates the default
    // image. Pinned as-is.
    let (status, content_type, bytes) =
        fetch_image(&app, &format!("/users/{member_mm}/image/default"), &member).await;
    assert_eq!(status, 200);
    assert_eq!(content_type, "image/png");
    assert_eq!(bytes, PNG_2X2);
}

#[tokio::test]
async fn upload_user_image_validation_contract() {
    let (app, _, member, _) = fixture().await;
    let member_mm = encode_mm_id(member.subject);

    // Divergence: oversized bodies return 400 here because the multipart read
    // error is mapped to BadRequest; Mattermost returns 413 when the request
    // exceeds FileSettings.MaxFileSize. Pinned as-is.
    let oversized = vec![0u8; MAX_IMAGE_SIZE + 1];
    let response = upload(&app, &member_mm, &member, &oversized).await;
    assert_eq!(400, response.status().as_u16());
    assert!(avatar_url(&app, member.subject).await.is_none());

    // Divergence: RustChat does not decode image payloads. Undecodable bytes
    // are stored under the avatar key and served back as image/png; no stored
    // avatar remains absent afterwards. Pinned as-is.
    let invalid = b"not a decodable image";
    let response = upload(&app, &member_mm, &member, invalid).await;
    assert_eq!(200, response.status().as_u16());

    let (status, content_type, bytes) =
        fetch_image(&app, &format!("/users/{member_mm}/image"), &member).await;
    assert_eq!(status, 200);
    assert_eq!(content_type, "image/png");
    assert_eq!(bytes, invalid, "undecodable bytes are stored verbatim");
    assert!(avatar_url(&app, member.subject).await.is_some());
}
