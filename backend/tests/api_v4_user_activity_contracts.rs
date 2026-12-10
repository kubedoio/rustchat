#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for four `partial` user-activity overrides:
//! custom-status clearing, recent-status deletion, the legacy client license
//! payload, and the marketplace first-admin-visit flag.
//!
//! Each test pins the Mattermost-observable status, response body, persisted
//! effect, and the authorization rule that protects the route.

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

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

/// A client with no cookie store, so requests are genuinely anonymous (the
/// shared `app.api_client` keeps `MMAUTHTOKEN` after fixture logins).
fn anonymous_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("failed to build anonymous HTTP client")
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind("User Activity Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let root = register_and_login(
        &app,
        org,
        "activityroot",
        "activityroot@example.com",
        "system_admin",
    )
    .await;
    let member = register_and_login(
        &app,
        org,
        "activitymember",
        "activitymember@example.com",
        "member",
    )
    .await;
    let target = register_and_login(
        &app,
        org,
        "activitytarget",
        "activitytarget@example.com",
        "member",
    )
    .await;

    Fixture {
        app,
        root,
        member,
        target,
    }
}

async fn status_fields(app: &common::TestApp, user: Uuid) -> (Option<String>, Option<String>) {
    sqlx::query_as("SELECT status_text, status_emoji FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read user status fields")
}

async fn presence(app: &common::TestApp, user: Uuid) -> String {
    sqlx::query_scalar("SELECT presence FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read user presence")
}

async fn recent_statuses(app: &common::TestApp, user: Uuid) -> Vec<Value> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT value FROM mattermost_preferences \
         WHERE user_id = $1 AND category = 'display_settings' AND name = 'recent_custom_status'",
    )
    .bind(user)
    .fetch_optional(&app.db_pool)
    .await
    .expect("failed to read recent custom statuses");

    raw.and_then(|value| serde_json::from_str::<Vec<Value>>(&value).ok())
        .unwrap_or_default()
}

async fn put_custom_status(
    app: &common::TestApp,
    caller: &AuthSession,
    target: Uuid,
    emoji: &str,
    text: &str,
) -> reqwest::Response {
    app.api_client
        .put(format!(
            "{}/api/v4/users/{}/status/custom",
            app.address,
            encode_mm_id(target)
        ))
        .header("Authorization", bearer(caller))
        .json(&json!({"emoji": emoji, "text": text, "duration": "dont_clear"}))
        .send()
        .await
        .expect("failed to set custom status")
}

async fn put_presence(
    app: &common::TestApp,
    caller: &AuthSession,
    target: Uuid,
    status: &str,
) -> reqwest::Response {
    app.api_client
        .put(format!(
            "{}/api/v4/users/{}/status",
            app.address,
            encode_mm_id(target)
        ))
        .header("Authorization", bearer(caller))
        .json(&json!({"status": status}))
        .send()
        .await
        .expect("failed to update presence")
}

#[tokio::test]
async fn delete_user_custom_status_contract() {
    let f = spawn_fixture().await;

    // Self service: set then clear, with the Mattermost status envelope.
    let set = put_custom_status(
        &f.app,
        &f.member,
        f.member.subject,
        ":coffee:",
        "Focus mode",
    )
    .await;
    assert_eq!(200, set.status().as_u16());
    let (text, emoji) = status_fields(&f.app, f.member.subject).await;
    assert_eq!(text.as_deref(), Some("Focus mode"));
    assert_eq!(emoji.as_deref(), Some(":coffee:"));

    let cleared = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/status/custom",
            f.app.address,
            encode_mm_id(f.member.subject)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("self custom status delete failed");
    assert_eq!(200, cleared.status().as_u16());
    assert_eq!(
        cleared.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    let (text, emoji) = status_fields(&f.app, f.member.subject).await;
    assert_eq!(text, None);
    assert_eq!(emoji, None);

    // A plain member cannot write another user's custom status; a system admin
    // can (Mattermost `edit_other_users`).
    let forbidden_put =
        put_custom_status(&f.app, &f.member, f.target.subject, ":sunny:", "Away").await;
    assert_eq!(403, forbidden_put.status().as_u16());
    let admin_put = put_custom_status(&f.app, &f.root, f.target.subject, ":sunny:", "Away").await;
    assert_eq!(200, admin_put.status().as_u16());
    let (text, _) = status_fields(&f.app, f.target.subject).await;
    assert_eq!(text.as_deref(), Some("Away"));

    // The recent list follows the same split for reads.
    let forbidden_recent = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/status/custom/recent",
            f.app.address,
            encode_mm_id(f.target.subject)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("foreign recent list read failed");
    assert_eq!(403, forbidden_recent.status().as_u16());

    let admin_recent = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/status/custom/recent",
            f.app.address,
            encode_mm_id(f.target.subject)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("system-admin recent list read failed");
    assert_eq!(200, admin_recent.status().as_u16());
    let admin_recent_body: Value = admin_recent.json().await.expect("invalid recent list");
    assert!(admin_recent_body
        .as_array()
        .expect("recent list should be an array")
        .iter()
        .any(|entry| entry["text"] == "Away"));

    // Presence updates use the same gate.
    let forbidden_presence = put_presence(&f.app, &f.member, f.target.subject, "dnd").await;
    assert_eq!(403, forbidden_presence.status().as_u16());
    let admin_presence = put_presence(&f.app, &f.root, f.target.subject, "away").await;
    assert_eq!(200, admin_presence.status().as_u16());
    assert_eq!(presence(&f.app, f.target.subject).await, "away");

    // Clearing another user's status is denied to members and allowed to
    // system admins.
    let forbidden_delete = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/status/custom",
            f.app.address,
            encode_mm_id(f.target.subject)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("foreign custom status delete failed");
    assert_eq!(403, forbidden_delete.status().as_u16());
    let (text, _) = status_fields(&f.app, f.target.subject).await;
    assert_eq!(text.as_deref(), Some("Away"));

    let admin_delete = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/status/custom",
            f.app.address,
            encode_mm_id(f.target.subject)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("system-admin custom status delete failed");
    assert_eq!(200, admin_delete.status().as_u16());
    assert_eq!(
        admin_delete.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    let (text, _) = status_fields(&f.app, f.target.subject).await;
    assert_eq!(text, None);

    // Malformed ids are a 400, not a 500.
    let malformed = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/not-a-user/status/custom",
            f.app.address
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("malformed custom status delete failed");
    assert_eq!(400, malformed.status().as_u16());
}

#[tokio::test]
async fn delete_recent_custom_status_contract() {
    let f = spawn_fixture().await;

    let set = put_custom_status(
        &f.app,
        &f.member,
        f.member.subject,
        ":coffee:",
        "Focus mode",
    )
    .await;
    assert_eq!(200, set.status().as_u16());
    assert!(recent_statuses(&f.app, f.member.subject)
        .await
        .iter()
        .any(|entry| entry["text"] == "Focus mode"));

    // Removing a recent entry returns the status envelope and drops the entry.
    let deleted = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/status/custom/recent/delete",
            f.app.address,
            encode_mm_id(f.member.subject)
        ))
        .header("Authorization", bearer(&f.member))
        .json(&json!({"emoji": ":coffee:", "text": "Focus mode"}))
        .send()
        .await
        .expect("self recent status delete failed");
    assert_eq!(200, deleted.status().as_u16());
    assert_eq!(
        deleted.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    assert!(recent_statuses(&f.app, f.member.subject)
        .await
        .iter()
        .all(|entry| entry["text"] != "Focus mode"));

    // A system admin may remove another user's recent entry; a plain member
    // may not.
    let set_target = put_custom_status(&f.app, &f.root, f.target.subject, ":sunny:", "Away").await;
    assert_eq!(200, set_target.status().as_u16());

    let forbidden = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/status/custom/recent/delete",
            f.app.address,
            encode_mm_id(f.target.subject)
        ))
        .header("Authorization", bearer(&f.member))
        .json(&json!({"emoji": ":sunny:", "text": "Away"}))
        .send()
        .await
        .expect("foreign recent status delete failed");
    assert_eq!(403, forbidden.status().as_u16());
    assert!(recent_statuses(&f.app, f.target.subject)
        .await
        .iter()
        .any(|entry| entry["text"] == "Away"));

    let admin = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/status/custom/recent/delete",
            f.app.address,
            encode_mm_id(f.target.subject)
        ))
        .header("Authorization", bearer(&f.root))
        .json(&json!({"emoji": ":sunny:", "text": "Away"}))
        .send()
        .await
        .expect("system-admin recent status delete failed");
    assert_eq!(200, admin.status().as_u16());
    assert_eq!(
        admin.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    assert!(recent_statuses(&f.app, f.target.subject)
        .await
        .iter()
        .all(|entry| entry["text"] != "Away"));
}

#[tokio::test]
async fn client_license_contract() {
    let f = spawn_fixture().await;

    // Mattermost rejects a missing or non-`old` format with 400.
    for uri in [
        "/api/v4/license/client".to_string(),
        "/api/v4/license/client?format=modern".to_string(),
    ] {
        let response = f
            .app
            .api_client
            .get(format!("{}{uri}", f.app.address))
            .send()
            .await
            .expect("invalid-format licence request failed");
        assert_eq!(400, response.status().as_u16(), "uri: {uri}");
    }

    // The legacy payload is available without a session, and the only
    // Mattermost-guaranteed unlicensed field is `IsLicensed`.
    let unauthenticated = anonymous_client()
        .get(format!(
            "{}/api/v4/license/client?format=old",
            f.app.address
        ))
        .send()
        .await
        .expect("unauthenticated licence request failed");
    assert_eq!(200, unauthenticated.status().as_u16());
    let body: Value = unauthenticated
        .json()
        .await
        .expect("licence payload should be JSON");
    assert!(
        body.as_object().is_some(),
        "legacy licence payload should be a string map"
    );
    assert_eq!(body["IsLicensed"], "false");
    for key in ["License", "LicenseKey", "license", "license_key"] {
        assert!(body.get(key).is_none(), "licence key `{key}` must not leak");
    }

    // An authenticated member receives the same sanitised free-build payload.
    let authenticated = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/license/client?format=old",
            f.app.address
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("authenticated licence request failed");
    assert_eq!(200, authenticated.status().as_u16());
    let authenticated_body: Value = authenticated
        .json()
        .await
        .expect("licence payload should be JSON");
    assert_eq!(authenticated_body["IsLicensed"], "false");
    assert!(authenticated_body.get("License").is_none());
}

#[tokio::test]
async fn first_admin_visit_marketplace_contract() {
    let f = spawn_fixture().await;

    // The flag lives in `server_config`; start from a known false value.
    sqlx::query(
        "UPDATE server_config SET plugins = jsonb_set( \
             COALESCE(plugins, '{}'::jsonb), '{marketplace}', \
             COALESCE(plugins->'marketplace', '{}'::jsonb) \
                 || '{\"first_admin_visit\": false}'::jsonb, true) \
         WHERE id = 'default'",
    )
    .execute(&f.app.db_pool)
    .await
    .expect("failed to reset first-admin-visit flag");

    // RustChat requires a session on both verbs. Mattermost registers POST with
    // APIHandler and answers an anonymous caller with 403 after its permission
    // check; the mandatory extractor here intentionally returns 401.
    let anonymous_post = anonymous_client()
        .post(format!(
            "{}/api/v4/plugins/marketplace/first_admin_visit",
            f.app.address
        ))
        .send()
        .await
        .expect("anonymous first-admin-visit write failed");
    assert_eq!(401, anonymous_post.status().as_u16());

    let initial = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/plugins/marketplace/first_admin_visit",
            f.app.address
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("first-admin-visit read failed");
    assert_eq!(200, initial.status().as_u16());
    let initial_body: Value = initial
        .json()
        .await
        .expect("invalid first-admin-visit body");
    assert_eq!(initial_body["name"], "FirstAdminVisitMarketplace");
    assert_eq!(initial_body["value"], "false");

    // Non-admin members are denied on both verbs.
    let forbidden_get = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/plugins/marketplace/first_admin_visit",
            f.app.address
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("non-admin first-admin-visit read failed");
    assert_eq!(403, forbidden_get.status().as_u16());

    let forbidden_post = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/plugins/marketplace/first_admin_visit",
            f.app.address
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("non-admin first-admin-visit write failed");
    assert_eq!(403, forbidden_post.status().as_u16());

    let stored: Option<bool> = sqlx::query_scalar(
        "SELECT (plugins->'marketplace'->>'first_admin_visit')::boolean \
         FROM server_config WHERE id = 'default'",
    )
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read first-admin-visit flag");
    assert_ne!(stored, Some(true));

    // A system admin flips the flag and receives the status envelope.
    let written = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/plugins/marketplace/first_admin_visit",
            f.app.address
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("system-admin first-admin-visit write failed");
    assert_eq!(200, written.status().as_u16());
    assert_eq!(
        written.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );

    let stored: Option<bool> = sqlx::query_scalar(
        "SELECT (plugins->'marketplace'->>'first_admin_visit')::boolean \
         FROM server_config WHERE id = 'default'",
    )
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read first-admin-visit flag");
    assert_eq!(stored, Some(true));

    let updated = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/plugins/marketplace/first_admin_visit",
            f.app.address
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("first-admin-visit read after write failed");
    assert_eq!(200, updated.status().as_u16());
    let updated_body: Value = updated
        .json()
        .await
        .expect("invalid first-admin-visit body");
    assert_eq!(updated_body["value"], "true");
}
