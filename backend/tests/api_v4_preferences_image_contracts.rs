#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for four `partial` user preference and image
//! overrides that still return the Mattermost status-only success envelope:
//!
//! - `PUT /api/v4/users/me/preferences`
//! - `PUT /api/v4/users/{user_id}/preferences`
//! - `POST /api/v4/users/{user_id}/preferences/delete`
//! - `POST /api/v4/users/{user_id}/image`
//!
//! Each test pins the response contract, the persisted effect, and the
//! authorization rule that protects the route.

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

/// Transparent 1x1 PNG also used by the avatar fallback in `users/media.rs`.
const PNG_1X1: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 0, 1, 0, 0, 5, 0, 1, 13, 10,
    45, 180, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

struct AuthSession {
    access: String,
    subject: Uuid,
}

struct Fixture {
    app: common::TestApp,
    // `root` is the only `system_admin`; the other accounts are plain members.
    root: AuthSession,
    member: AuthSession,
    target: AuthSession,
}

async fn register_and_login(
    app: &common::TestApp,
    org: Uuid,
    username: &str,
    email: &str,
    role: &str,
) -> AuthSession {
    let user_data = json!({
        "username": username,
        "email": email,
        "password": "Password123!",
        "display_name": username,
        "org_id": org
    });

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&user_data)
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

    let login_res = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({
            "login_id": email,
            "password": "Password123!"
        }))
        .send()
        .await
        .expect("failed to log in");

    assert_eq!(200, login_res.status().as_u16(), "login should succeed");
    let access = login_res
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("login Token header should be valid ASCII")
        .to_string();

    AuthSession { access, subject }
}

fn bearer(session: &AuthSession) -> String {
    format!("Bearer {}", session.access)
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind("Preferences Image Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let root = register_and_login(
        &app,
        org,
        "prefroot",
        "prefroot@example.com",
        "system_admin",
    )
    .await;
    let member =
        register_and_login(&app, org, "prefmember", "prefmember@example.com", "member").await;
    let target =
        register_and_login(&app, org, "preftarget", "preftarget@example.com", "member").await;

    Fixture {
        app,
        root,
        member,
        target,
    }
}

fn preference(user_id: &str, category: &str, name: &str, value: &str) -> Value {
    json!({
        "user_id": user_id,
        "category": category,
        "name": name,
        "value": value,
    })
}

fn preference_value(prefs: &[Value], category: &str, name: &str) -> Option<String> {
    prefs
        .iter()
        .find(|pref| pref["category"] == category && pref["name"] == name)
        .and_then(|pref| pref["value"].as_str())
        .map(str::to_string)
}

async fn preference_row(
    app: &common::TestApp,
    user_id: Uuid,
    category: &str,
    name: &str,
) -> Option<(Uuid, String)> {
    sqlx::query_as(
        "SELECT user_id, value FROM mattermost_preferences \
         WHERE user_id = $1 AND category = $2 AND name = $3",
    )
    .bind(user_id)
    .bind(category)
    .bind(name)
    .fetch_optional(&app.db_pool)
    .await
    .expect("failed to read preference row")
}

#[tokio::test]
async fn update_my_preferences_contract() {
    let f = spawn_fixture().await;
    let member_mm = encode_mm_id(f.member.subject);

    let first = json!([
        preference(&member_mm, "contract", "theme", "dark"),
        preference(&member_mm, "contract", "color", "blue"),
    ]);

    let response = f
        .app
        .api_client
        .put(format!("{}/api/v4/users/me/preferences", f.app.address))
        .header("Authorization", bearer(&f.member))
        .json(&first)
        .send()
        .await
        .expect("failed to update own preferences");
    assert_eq!(200, response.status().as_u16());
    let body: Value = response.json().await.expect("invalid preferences body");
    assert_eq!(body, json!({"status": "OK"}));

    let fetched: Vec<Value> = f
        .app
        .api_client
        .get(format!("{}/api/v4/users/me/preferences", f.app.address))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("failed to fetch own preferences")
        .json()
        .await
        .expect("invalid preferences response");
    assert_eq!(
        preference_value(&fetched, "contract", "theme").as_deref(),
        Some("dark")
    );
    assert_eq!(
        preference_value(&fetched, "contract", "color").as_deref(),
        Some("blue")
    );

    // Re-submitting the same key must update in place, not duplicate it.
    let updated = json!([preference(&member_mm, "contract", "theme", "light")]);
    let response = f
        .app
        .api_client
        .put(format!("{}/api/v4/users/me/preferences", f.app.address))
        .header("Authorization", bearer(&f.member))
        .json(&updated)
        .send()
        .await
        .expect("failed to update own preferences again");
    assert_eq!(200, response.status().as_u16());

    let fetched: Vec<Value> = f
        .app
        .api_client
        .get(format!("{}/api/v4/users/me/preferences", f.app.address))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("failed to fetch own preferences after upsert")
        .json()
        .await
        .expect("invalid preferences response");
    assert_eq!(
        preference_value(&fetched, "contract", "theme").as_deref(),
        Some("light")
    );

    let (owner, value) = preference_row(&f.app, f.member.subject, "contract", "theme")
        .await
        .expect("preference row should be persisted");
    assert_eq!(owner, f.member.subject);
    assert_eq!(value, "light");

    // Empty and oversized batches are rejected before any write.
    let oversized: Vec<Value> = (0..101)
        .map(|index| {
            preference(
                &member_mm,
                "contract",
                &format!("oversized-{index}"),
                "value",
            )
        })
        .collect();

    for invalid in [json!([]), Value::Array(oversized)] {
        let response = f
            .app
            .api_client
            .put(format!("{}/api/v4/users/me/preferences", f.app.address))
            .header("Authorization", bearer(&f.member))
            .json(&invalid)
            .send()
            .await
            .expect("failed to send invalid preferences batch");
        assert_eq!(400, response.status().as_u16());
    }

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mattermost_preferences \
         WHERE user_id = $1 AND category = 'contract' AND name LIKE 'oversized-%'",
    )
    .bind(f.member.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to count oversized preference rows");
    assert_eq!(0, count, "invalid batches must not persist anything");
}

#[tokio::test]
async fn update_user_preferences_contract() {
    let f = spawn_fixture().await;
    let target_mm = encode_mm_id(f.target.subject);

    // A plain member cannot write another user's preferences.
    let forbidden = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{target_mm}/preferences",
            f.app.address
        ))
        .header("Authorization", bearer(&f.member))
        .json(&json!([preference(
            &target_mm, "contract", "theme", "dark"
        )]))
        .send()
        .await
        .expect("failed to send forbidden preference update");
    assert_eq!(403, forbidden.status().as_u16());
    assert!(
        preference_row(&f.app, f.target.subject, "contract", "theme")
            .await
            .is_none(),
        "forbidden write must not persist"
    );

    // The target may update their own preferences through the path route.
    let response = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{target_mm}/preferences",
            f.app.address
        ))
        .header("Authorization", bearer(&f.target))
        .json(&json!([preference(
            &target_mm, "contract", "theme", "dark"
        )]))
        .send()
        .await
        .expect("failed to update own preferences by user id");
    assert_eq!(200, response.status().as_u16());
    let body: Value = response.json().await.expect("invalid preferences body");
    assert_eq!(body, json!({"status": "OK"}));

    // `resolve_user_id` grants USER_MANAGE, so a system admin may update
    // another user, and the row must still belong to that target user.
    let response = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{target_mm}/preferences",
            f.app.address
        ))
        .header("Authorization", bearer(&f.root))
        .json(&json!([preference(
            &target_mm, "contract", "theme", "light"
        )]))
        .send()
        .await
        .expect("failed to update another user's preferences as system admin");
    assert_eq!(200, response.status().as_u16());
    let body: Value = response.json().await.expect("invalid preferences body");
    assert_eq!(body, json!({"status": "OK"}));

    let (owner, value) = preference_row(&f.app, f.target.subject, "contract", "theme")
        .await
        .expect("target preference row should be persisted");
    assert_eq!(owner, f.target.subject, "row belongs to the target user");
    assert_eq!(value, "light", "system-admin write reached the target row");
    assert!(
        preference_row(&f.app, f.root.subject, "contract", "theme")
            .await
            .is_none(),
        "the acting admin must not receive the target's preference"
    );
    assert!(
        preference_row(&f.app, f.member.subject, "contract", "theme")
            .await
            .is_none(),
        "the forbidden member must not receive the target's preference"
    );

    let target_prefs: Vec<Value> = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/users/{target_mm}/preferences",
            f.app.address
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("failed to fetch target preferences")
        .json()
        .await
        .expect("invalid preferences response");
    assert_eq!(
        preference_value(&target_prefs, "contract", "theme").as_deref(),
        Some("light")
    );
}

#[tokio::test]
async fn delete_user_preferences_contract() {
    let f = spawn_fixture().await;
    let member_mm = encode_mm_id(f.member.subject);
    let target_mm = encode_mm_id(f.target.subject);

    let seeded = json!([
        preference(&target_mm, "contract", "keep", "keep-value"),
        preference(&target_mm, "contract", "remove", "remove-value"),
    ]);
    let response = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{target_mm}/preferences",
            f.app.address
        ))
        .header("Authorization", bearer(&f.target))
        .json(&seeded)
        .send()
        .await
        .expect("failed to seed target preferences");
    assert_eq!(200, response.status().as_u16());
    assert!(preference_row(&f.app, f.target.subject, "contract", "keep")
        .await
        .is_some());
    assert!(
        preference_row(&f.app, f.target.subject, "contract", "remove")
            .await
            .is_some()
    );

    // A plain member cannot delete another user's preferences.
    let forbidden = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{target_mm}/preferences/delete",
            f.app.address
        ))
        .header("Authorization", bearer(&f.member))
        .json(&json!([preference(
            &member_mm,
            "contract",
            "remove",
            "remove-value"
        )]))
        .send()
        .await
        .expect("failed to send forbidden preference delete");
    assert_eq!(403, forbidden.status().as_u16());
    assert!(
        preference_row(&f.app, f.target.subject, "contract", "remove")
            .await
            .is_some(),
        "forbidden delete must not remove the target row"
    );

    let response = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{target_mm}/preferences/delete",
            f.app.address
        ))
        .header("Authorization", bearer(&f.target))
        .json(&json!([preference(
            &target_mm,
            "contract",
            "remove",
            "remove-value"
        )]))
        .send()
        .await
        .expect("failed to delete own preference");
    assert_eq!(200, response.status().as_u16());
    let body: Value = response.json().await.expect("invalid delete body");
    assert_eq!(body, json!({"status": "OK"}));

    assert!(
        preference_row(&f.app, f.target.subject, "contract", "remove")
            .await
            .is_none(),
        "the deleted key is gone"
    );
    let (owner, value) = preference_row(&f.app, f.target.subject, "contract", "keep")
        .await
        .expect("the untouched key should remain");
    assert_eq!(owner, f.target.subject);
    assert_eq!(value, "keep-value");

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mattermost_preferences \
         WHERE user_id = $1 AND category = 'contract'",
    )
    .bind(f.target.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to count target preference rows");
    assert_eq!(1, count, "only the requested key is deleted");
}

#[tokio::test]
async fn upload_user_image_contract() {
    let f = spawn_fixture().await;
    let member_mm = encode_mm_id(f.member.subject);
    let target_mm = encode_mm_id(f.target.subject);

    // A multipart body without an image field is rejected.
    let no_image = reqwest::multipart::Form::new().text("note", "not an image");
    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/users/{member_mm}/image", f.app.address))
        .header("Authorization", bearer(&f.member))
        .multipart(no_image)
        .send()
        .await
        .expect("failed to send request without an image field");
    assert_eq!(400, response.status().as_u16());

    // Uploading another user's image is forbidden even with a valid PNG.
    let other_upload = reqwest::multipart::Form::new().part(
        "image",
        reqwest::multipart::Part::bytes(PNG_1X1.to_vec())
            .file_name("avatar.png")
            .mime_str("image/png")
            .expect("image/png is a valid MIME type"),
    );
    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/users/{target_mm}/image", f.app.address))
        .header("Authorization", bearer(&f.member))
        .multipart(other_upload)
        .send()
        .await
        .expect("failed to send forbidden image upload");
    assert_eq!(403, response.status().as_u16());
    let target_avatar: Option<String> =
        sqlx::query_scalar("SELECT avatar_url FROM users WHERE id = $1")
            .bind(f.target.subject)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read target avatar_url");
    assert!(target_avatar.is_none(), "forbidden upload must not persist");

    // Uploading the caller's own image succeeds and records the avatar URL.
    let upload = reqwest::multipart::Form::new().part(
        "image",
        reqwest::multipart::Part::bytes(PNG_1X1.to_vec())
            .file_name("avatar.png")
            .mime_str("image/png")
            .expect("image/png is a valid MIME type"),
    );
    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/users/{member_mm}/image", f.app.address))
        .header("Authorization", bearer(&f.member))
        .multipart(upload)
        .send()
        .await
        .expect("failed to upload own image");
    assert_eq!(200, response.status().as_u16());
    let body: Value = response.json().await.expect("invalid image upload body");
    assert_eq!(body, json!({"status": "OK"}));

    let avatar_url: Option<String> =
        sqlx::query_scalar("SELECT avatar_url FROM users WHERE id = $1")
            .bind(f.member.subject)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read member avatar_url");
    let expected_avatar = format!("/api/v4/users/{member_mm}/image");
    assert_eq!(avatar_url.as_deref(), Some(expected_avatar.as_str()));

    let response = f
        .app
        .api_client
        .get(format!("{}/api/v4/users/{member_mm}/image", f.app.address))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("failed to fetch uploaded image");
    assert_eq!(200, response.status().as_u16());
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .expect("image response should carry a content type")
        .to_str()
        .expect("content type header should be valid ASCII")
        .to_string();
    assert_eq!("image/png", content_type);
    let bytes = response
        .bytes()
        .await
        .expect("failed to read uploaded image bytes");
    assert!(!bytes.is_empty(), "image response must contain bytes");
    assert_eq!(PNG_1X1, bytes.as_ref(), "stored image round-trips");
}
