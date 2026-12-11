#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for the Mattermost v4 user preference routes.
//!
//! Covers both `me` and explicit `{user_id}` list routes, the category and
//! category/name lookups, both PUT routes, and preference deletion. The
//! documented divergences are pinned as RustChat behaves today: an unknown
//! category returns `200 []` (Mattermost 404) and an absent category/name
//! pair returns 404 (Mattermost 400).

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;
mod common;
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
        .bind("Preferences Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let root = register(
        &app,
        org,
        "prefroot",
        "prefroot@example.com",
        "system_admin",
    )
    .await;
    let member = register(&app, org, "prefmember", "prefmember@example.com", "member").await;
    let target = register(&app, org, "preftarget", "preftarget@example.com", "member").await;
    (app, root, member, target)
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

async fn put(app: &common::TestApp, path_user: &str, auth: &Auth, prefs: Value) -> (u16, Value) {
    let response = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/preferences",
            app.address, path_user
        ))
        .header("Authorization", bearer(auth))
        .json(&prefs)
        .send()
        .await
        .expect("failed to update preferences");
    status_and_json(response).await
}

async fn get(app: &common::TestApp, path: &str, auth: &Auth) -> (u16, Value) {
    let response = app
        .api_client
        .get(format!("{}/api/v4{}", app.address, path))
        .header("Authorization", bearer(auth))
        .send()
        .await
        .expect("failed to fetch preferences");
    status_and_json(response).await
}

async fn status_and_json(response: reqwest::Response) -> (u16, Value) {
    let status = response.status().as_u16();
    let body = response.json().await.expect("response should be JSON");
    (status, body)
}

#[tokio::test]
async fn list_and_update_my_preferences_contract() {
    let (app, _, member, _) = fixture().await;
    let member_mm = encode_mm_id(member.subject);

    let (status, body) = put(
        &app,
        "me",
        &member,
        json!([
            preference(&member_mm, "contract", "theme", "dark"),
            preference(&member_mm, "contract", "color", "blue"),
        ]),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({"status": "OK"}));

    // The stored rows round-trip through the read route.
    let (status, body) = get(&app, "/users/me/preferences", &member).await;
    assert_eq!(status, 200);
    let fetched = body.as_array().expect("preferences should be an array");
    assert_eq!(
        preference_value(fetched, "contract", "theme").as_deref(),
        Some("dark")
    );

    // Re-submitting the same key updates in place instead of duplicating.
    let (status, _) = put(
        &app,
        "me",
        &member,
        json!([preference(&member_mm, "contract", "theme", "light")]),
    )
    .await;
    assert_eq!(status, 200);
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mattermost_preferences \
         WHERE user_id = $1 AND category = 'contract' AND name = 'theme'",
    )
    .bind(member.subject)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to count preference rows");
    assert_eq!(1, count, "upsert must not duplicate the key");
    let (owner, value) = preference_row(&app, member.subject, "contract", "theme")
        .await
        .expect("preference row should be persisted");
    assert_eq!((owner, value.as_str()), (member.subject, "light"));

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
        let (status, _) = put(&app, "me", &member, invalid).await;
        assert_eq!(status, 400);
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mattermost_preferences \
         WHERE user_id = $1 AND category = 'contract' AND name LIKE 'oversized-%'",
    )
    .bind(member.subject)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to count oversized preference rows");
    assert_eq!(0, count, "invalid batches must not persist anything");
}

#[tokio::test]
async fn preference_read_contract() {
    let (app, root, member, target) = fixture().await;
    let member_mm = encode_mm_id(member.subject);
    let target_mm = encode_mm_id(target.subject);

    let (status, _) = put(
        &app,
        &member_mm,
        &member,
        json!([
            preference(&member_mm, "sidebar", "alpha", "one"),
            preference(&member_mm, "sidebar", "beta", "two"),
            preference(&member_mm, "theme", "color", "purple"),
        ]),
    )
    .await;
    assert_eq!(status, 200);
    let (status, _) = put(
        &app,
        &target_mm,
        &target,
        json!([preference(&target_mm, "theme", "color", "green")]),
    )
    .await;
    assert_eq!(status, 200);

    // Self list, explicit user id, and no cross-user leakage.
    let (status, mine) = get(&app, "/users/me/preferences", &member).await;
    assert_eq!(status, 200);
    assert!(
        preference_value(
            mine.as_array().expect("preferences array"),
            "theme",
            "color"
        )
        .as_deref()
            == Some("purple")
    );
    let (status, _) = get(&app, &format!("/users/{member_mm}/preferences"), &member).await;
    assert_eq!(status, 200);

    // A plain member cannot read another user's preferences; the system
    // admin has USER_MANAGE and can.
    let (status, _) = get(&app, &format!("/users/{target_mm}/preferences"), &member).await;
    assert_eq!(status, 403);
    let (status, admin_view) = get(&app, &format!("/users/{target_mm}/preferences"), &root).await;
    assert_eq!(status, 200);
    assert_eq!(
        preference_value(
            admin_view.as_array().expect("preferences array"),
            "theme",
            "color"
        )
        .as_deref(),
        Some("green")
    );

    // Category filtering returns only the requested category.
    let (status, category) = get(&app, "/users/me/preferences/sidebar", &member).await;
    assert_eq!(status, 200);
    let category = category.as_array().expect("category array");
    assert_eq!(2, category.len());
    assert_eq!(
        preference_value(category, "sidebar", "alpha").as_deref(),
        Some("one")
    );
    let (status, _) = get(
        &app,
        &format!("/users/{member_mm}/preferences/theme"),
        &target,
    )
    .await;
    assert_eq!(status, 403);

    // Single preference lookup by category and name.
    let (status, single) = get(
        &app,
        &format!("/users/{member_mm}/preferences/sidebar/name/alpha"),
        &member,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(single["value"], json!("one"));
    assert_eq!(single["category"], json!("sidebar"));

    // Divergence: RustChat returns 404 for an absent category/name pair while
    // Mattermost's preference store error surfaces as 400. Pinned as-is.
    let (status, _) = get(
        &app,
        &format!("/users/{member_mm}/preferences/sidebar/name/missing"),
        &member,
    )
    .await;
    assert_eq!(status, 404);

    // Divergence: RustChat returns 200 [] for an unknown category while
    // Mattermost returns 404 when the category has no rows. Pinned as-is.
    for path in [
        "/users/me/preferences/missing",
        &format!("/users/{member_mm}/preferences/missing"),
    ] {
        let (status, body) = get(&app, path, &member).await;
        assert_eq!(status, 200);
        assert!(body.as_array().expect("category array").is_empty());
    }
}

#[tokio::test]
async fn update_user_preferences_authorization_contract() {
    let (app, root, member, target) = fixture().await;
    let target_mm = encode_mm_id(target.subject);

    // A plain member cannot write another user's preferences.
    let (status, _) = put(
        &app,
        &target_mm,
        &member,
        json!([preference(&target_mm, "contract", "theme", "dark")]),
    )
    .await;
    assert_eq!(status, 403);
    assert!(
        preference_row(&app, target.subject, "contract", "theme")
            .await
            .is_none(),
        "forbidden write must not persist"
    );

    // The target may update their own preferences through the path route.
    let (status, body) = put(
        &app,
        &target_mm,
        &target,
        json!([preference(&target_mm, "contract", "theme", "dark")]),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({"status": "OK"}));

    // `resolve_user_id` grants USER_MANAGE, so a system admin may update
    // another user, and the row must still belong to that target user.
    let (status, _) = put(
        &app,
        &target_mm,
        &root,
        json!([preference(&target_mm, "contract", "theme", "light")]),
    )
    .await;
    assert_eq!(status, 200);
    let (owner, value) = preference_row(&app, target.subject, "contract", "theme")
        .await
        .expect("target preference row should be persisted");
    assert_eq!((owner, value.as_str()), (target.subject, "light"));
    assert!(
        preference_row(&app, root.subject, "contract", "theme")
            .await
            .is_none(),
        "the acting admin must not receive the target's preference"
    );
    assert!(
        preference_row(&app, member.subject, "contract", "theme")
            .await
            .is_none(),
        "the forbidden member must not receive the target's preference"
    );
}

#[tokio::test]
async fn delete_user_preferences_contract() {
    let (app, root, member, target) = fixture().await;
    let target_mm = encode_mm_id(target.subject);

    let (status, _) = put(
        &app,
        &target_mm,
        &target,
        json!([
            preference(&target_mm, "contract", "keep", "keep-value"),
            preference(&target_mm, "contract", "remove", "remove-value"),
        ]),
    )
    .await;
    assert_eq!(status, 200);
    let delete = |auth: &Auth, name: &str| {
        app.api_client
            .post(format!(
                "{}/api/v4/users/{target_mm}/preferences/delete",
                app.address
            ))
            .header("Authorization", bearer(auth))
            .json(&json!([preference(
                &target_mm,
                "contract",
                name,
                &format!("{name}-value")
            )]))
            .send()
    };

    // A plain member cannot delete another user's preferences.
    let response = delete(&member, "remove")
        .await
        .expect("failed to send forbidden preference delete");
    assert_eq!(403, response.status().as_u16());
    assert!(
        preference_row(&app, target.subject, "contract", "remove")
            .await
            .is_some(),
        "forbidden delete must not remove the target row"
    );

    // The target deletes exactly one key.
    let response = delete(&target, "remove")
        .await
        .expect("failed to delete own preference");
    assert_eq!(200, response.status().as_u16());
    let body: Value = response.json().await.expect("invalid delete body");
    assert_eq!(body, json!({"status": "OK"}));
    assert!(
        preference_row(&app, target.subject, "contract", "remove")
            .await
            .is_none(),
        "the deleted key is gone"
    );
    let (owner, value) = preference_row(&app, target.subject, "contract", "keep")
        .await
        .expect("the untouched key should remain");
    assert_eq!((owner, value.as_str()), (target.subject, "keep-value"));

    // The system admin may delete the remaining target preference.
    let response = delete(&root, "keep")
        .await
        .expect("failed to delete preference as system admin");
    assert_eq!(200, response.status().as_u16());
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mattermost_preferences \
         WHERE user_id = $1 AND category = 'contract'",
    )
    .bind(target.subject)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to count target preference rows");
    assert_eq!(0, count, "selective deletes removed both requested keys");
}
