//! Route-level regression tests for E10 user response sanitization and
//! organization-scoped user lookups.

#![allow(clippy::needless_borrows_for_generic_args)]

use reqwest::StatusCode;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::common::spawn_app;

mod common;

struct Account {
    token: String,
    id: Uuid,
    email: String,
}

async fn insert_org(app: &common::TestApp, name: &str) -> Uuid {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(name)
        .execute(&app.db_pool)
        .await
        .expect("create organization");
    org_id
}

async fn register_and_login(
    app: &common::TestApp,
    org_id: Uuid,
    username: &str,
    role: &str,
) -> Account {
    let email = format!("{username}@example.com");
    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": "Password123!",
            "display_name": username,
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register request")
        .error_for_status()
        .expect("registration should succeed");

    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = $1")
        .bind(username)
        .fetch_one(&app.db_pool)
        .await
        .expect("lookup registered user");
    sqlx::query("UPDATE users SET role = $1 WHERE id = $2")
        .bind(role)
        .bind(id)
        .execute(&app.db_pool)
        .await
        .expect("set role");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": "Password123!"}))
        .send()
        .await
        .expect("login request")
        .error_for_status()
        .expect("login should succeed");
    let token = login
        .headers()
        .get("Token")
        .and_then(|value| value.to_str().ok())
        .expect("Token header")
        .to_string();

    Account { token, id, email }
}

async fn get_user(app: &common::TestApp, token: &str, path: &str) -> (StatusCode, Value) {
    let res = app
        .api_client
        .get(format!("{}{}", app.address, path))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("user request");
    let status = res.status();
    let body = res.json::<Value>().await.unwrap_or(Value::Null);
    (status, body)
}

#[tokio::test]
async fn user_responses_redact_email_and_admin_metadata_for_other_viewers() {
    let app = spawn_app().await;
    let org = insert_org(&app, "User Privacy Org").await;
    let viewer = register_and_login(&app, org, "privacy_viewer", "member").await;
    let target = register_and_login(&app, org, "privacy_target", "system_admin").await;
    let admin = register_and_login(&app, org, "privacy_admin", "system_admin").await;

    // Self view keeps required account fields.
    let (status, me) = get_user(&app, &viewer.token, "/api/v4/users/me").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["email"], viewer.email);
    assert_eq!(me["email_verified"], true);
    assert_eq!(me["roles"], "system_user");

    // Another member sees public profile fields but not private account data.
    let (status, other) = get_user(
        &app,
        &viewer.token,
        &format!("/api/v4/users/{}", encode_mm_id(target.id)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(other["email"], "");
    assert_eq!(other["email_verified"], false);
    assert_eq!(other["roles"], "system_user");
    assert_eq!(other["failed_attempts"], 0);
    assert_eq!(other["mfa_active"], false);

    let (status, by_username) =
        get_user(&app, &viewer.token, "/api/v4/users/username/privacy_target").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(by_username["email"], "");
    assert_eq!(by_username["roles"], "system_user");

    // Self and global admins retain private fields and roles.
    let (status, target_self) = get_user(
        &app,
        &target.token,
        &format!("/api/v4/users/{}", encode_mm_id(target.id)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(target_self["email"], target.email);
    assert_eq!(target_self["email_verified"], true);
    assert!(
        target_self["roles"]
            .as_str()
            .unwrap_or_default()
            .contains("system_admin"),
        "self should see admin role: {target_self}"
    );

    let (status, admin_view) = get_user(
        &app,
        &admin.token,
        &format!("/api/v4/users/{}", encode_mm_id(target.id)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admin_view["email"], target.email);
    assert_eq!(admin_view["email_verified"], true);
    assert!(admin_view["roles"]
        .as_str()
        .unwrap_or_default()
        .contains("system_admin"));

    // Lists, searches and bulk endpoints are also viewer-aware.
    let search = app
        .api_client
        .post(format!("{}/api/v4/users/search", app.address))
        .header("Authorization", format!("Bearer {}", viewer.token))
        .json(&json!({"term": "privacy_target"}))
        .send()
        .await
        .expect("search request");
    assert_eq!(search.status(), StatusCode::OK);
    let found = search.json::<Value>().await.expect("search json");
    let found_target = found
        .as_array()
        .expect("search array")
        .iter()
        .find(|u| u["id"] == encode_mm_id(target.id))
        .expect("target should be found by username");
    assert_eq!(found_target["email"], "");
    assert_eq!(found_target["roles"], "system_user");

    // Email fragments must not act as an oracle for ordinary members.
    let email_search = app
        .api_client
        .post(format!("{}/api/v4/users/search", app.address))
        .header("Authorization", format!("Bearer {}", viewer.token))
        .json(&json!({"term": target.email}))
        .send()
        .await
        .expect("email search request");
    assert_eq!(email_search.status(), StatusCode::OK);
    let email_found = email_search
        .json::<Value>()
        .await
        .expect("email search json");
    assert!(
        !email_found
            .as_array()
            .expect("search array")
            .iter()
            .any(|u| u["id"] == encode_mm_id(target.id)),
        "non-admin search must not match another user's hidden email: {email_found}"
    );

    let admin_email_search = app
        .api_client
        .post(format!("{}/api/v4/users/search", app.address))
        .header("Authorization", format!("Bearer {}", admin.token))
        .json(&json!({"term": target.email}))
        .send()
        .await
        .expect("admin email search request");
    assert_eq!(admin_email_search.status(), StatusCode::OK);
    let admin_found = admin_email_search
        .json::<Value>()
        .await
        .expect("admin email search json");
    assert!(admin_found
        .as_array()
        .expect("search array")
        .iter()
        .any(|u| u["id"] == encode_mm_id(target.id) && u["email"] == target.email));

    let by_ids = app
        .api_client
        .post(format!("{}/api/v4/users/ids", app.address))
        .header("Authorization", format!("Bearer {}", viewer.token))
        .json(&json!([encode_mm_id(viewer.id), encode_mm_id(target.id)]))
        .send()
        .await
        .expect("users/ids request");
    assert_eq!(by_ids.status(), StatusCode::OK);
    let ids_body = by_ids.json::<Value>().await.expect("users/ids json");
    let ids = ids_body.as_array().expect("ids array");
    let self_row = ids
        .iter()
        .find(|u| u["id"] == encode_mm_id(viewer.id))
        .expect("self row");
    let other_row = ids
        .iter()
        .find(|u| u["id"] == encode_mm_id(target.id))
        .expect("target row");
    assert_eq!(self_row["email"], viewer.email);
    assert_eq!(other_row["email"], "");
    assert_eq!(other_row["roles"], "system_user");

    let by_usernames = app
        .api_client
        .post(format!("{}/api/v4/users/usernames", app.address))
        .header("Authorization", format!("Bearer {}", viewer.token))
        .json(&json!(["privacy_viewer", "privacy_target"]))
        .send()
        .await
        .expect("users/usernames request");
    assert_eq!(by_usernames.status(), StatusCode::OK);
    let usernames_body = by_usernames.json::<Value>().await.expect("usernames json");
    for user in usernames_body.as_array().expect("usernames array") {
        if user["id"] == encode_mm_id(target.id) {
            assert_eq!(user["email"], "");
            assert_eq!(user["roles"], "system_user");
        }
    }

    let list = app
        .api_client
        .get(format!("{}/api/v4/users", app.address))
        .header("Authorization", format!("Bearer {}", viewer.token))
        .send()
        .await
        .expect("users list request");
    assert_eq!(list.status(), StatusCode::OK);
    let list_body = list.json::<Value>().await.expect("users list json");
    assert!(!list_body.as_array().expect("users array").is_empty());
    assert!(list_body
        .as_array()
        .expect("users array")
        .iter()
        .all(|u| u["email"] == "" || u["id"] == encode_mm_id(viewer.id)));
}

#[tokio::test]
async fn cross_org_user_lookups_are_scoped_out_and_indistinguishable_from_missing() {
    let app = spawn_app().await;
    let org_a = insert_org(&app, "Privacy Org A").await;
    let org_b = insert_org(&app, "Privacy Org B").await;
    let viewer = register_and_login(&app, org_a, "privacy_org_a", "member").await;
    let foreign = register_and_login(&app, org_b, "privacy_org_b", "system_admin").await;
    let admin = register_and_login(&app, org_a, "privacy_global_admin", "system_admin").await;
    let missing = Uuid::new_v4();

    // By ID: cross-org and nonexistent both return the same 404.
    let (foreign_status, foreign_body) = get_user(
        &app,
        &viewer.token,
        &format!("/api/v4/users/{}", encode_mm_id(foreign.id)),
    )
    .await;
    let (missing_status, missing_body) = get_user(
        &app,
        &viewer.token,
        &format!("/api/v4/users/{}", encode_mm_id(missing)),
    )
    .await;
    assert_eq!(foreign_status, StatusCode::NOT_FOUND);
    assert_eq!(missing_status, StatusCode::NOT_FOUND);
    assert_eq!(foreign_body["error"]["code"], missing_body["error"]["code"]);

    // By username: same non-enumerating behavior.
    let (foreign_status, foreign_body) =
        get_user(&app, &viewer.token, "/api/v4/users/username/privacy_org_b").await;
    let (missing_status, missing_body) = get_user(
        &app,
        &viewer.token,
        "/api/v4/users/username/no_such_user_anywhere",
    )
    .await;
    assert_eq!(foreign_status, StatusCode::NOT_FOUND);
    assert_eq!(missing_status, StatusCode::NOT_FOUND);
    assert_eq!(foreign_body["error"]["code"], missing_body["error"]["code"]);

    // Bulk endpoints scope out cross-org users.
    let ids_res = app
        .api_client
        .post(format!("{}/api/v4/users/ids", app.address))
        .header("Authorization", format!("Bearer {}", viewer.token))
        .json(&json!([encode_mm_id(foreign.id), encode_mm_id(missing)]))
        .send()
        .await
        .expect("ids request");
    assert_eq!(ids_res.status(), StatusCode::OK);
    assert_eq!(ids_res.json::<Value>().await.expect("ids body"), json!([]));

    let usernames_res = app
        .api_client
        .post(format!("{}/api/v4/users/usernames", app.address))
        .header("Authorization", format!("Bearer {}", viewer.token))
        .json(&json!(["privacy_org_b"]))
        .send()
        .await
        .expect("usernames request");
    assert_eq!(usernames_res.status(), StatusCode::OK);
    assert_eq!(
        usernames_res.json::<Value>().await.expect("usernames body"),
        json!([])
    );

    let search_res = app
        .api_client
        .post(format!("{}/api/v4/users/search", app.address))
        .header("Authorization", format!("Bearer {}", viewer.token))
        .json(&json!({"term": "privacy_org_b"}))
        .send()
        .await
        .expect("search request");
    assert_eq!(search_res.status(), StatusCode::OK);
    assert_eq!(
        search_res.json::<Value>().await.expect("search body"),
        json!([])
    );

    // A global admin can still look up the cross-org user and see required fields.
    let (status, body) = get_user(
        &app,
        &admin.token,
        &format!("/api/v4/users/{}", encode_mm_id(foreign.id)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["email"], foreign.email);
}

#[tokio::test]
async fn team_and_channel_member_search_only_matches_email_for_admins() {
    let app = spawn_app().await;
    let org = insert_org(&app, "Privacy Member Search Org").await;
    let viewer = register_and_login(&app, org, "privacy_search_viewer", "member").await;
    let target = register_and_login(&app, org, "privacy_search_target", "member").await;
    let admin = register_and_login(&app, org, "privacy_search_admin", "system_admin").await;

    let team_id = Uuid::new_v4();
    sqlx::query("INSERT INTO teams (id, org_id, name, display_name) VALUES ($1, $2, $3, $4)")
        .bind(team_id)
        .bind(org)
        .bind("privacy-search-team")
        .bind("Privacy Search Team")
        .execute(&app.db_pool)
        .await
        .expect("create team");

    let channel_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, type, name, display_name) VALUES ($1, $2, 'public', $3, $4)",
    )
    .bind(channel_id)
    .bind(team_id)
    .bind("privacy-search-channel")
    .bind("Privacy Search Channel")
    .execute(&app.db_pool)
    .await
    .expect("create channel");

    for account in [&viewer, &target, &admin] {
        sqlx::query("INSERT INTO team_members (team_id, user_id) VALUES ($1, $2)")
            .bind(team_id)
            .bind(account.id)
            .execute(&app.db_pool)
            .await
            .expect("add team member");
        sqlx::query("INSERT INTO channel_members (channel_id, user_id) VALUES ($1, $2)")
            .bind(channel_id)
            .bind(account.id)
            .execute(&app.db_pool)
            .await
            .expect("add channel member");
    }

    async fn search(app: &common::TestApp, token: &str, body: Value) -> Vec<Value> {
        let res = app
            .api_client
            .post(format!("{}/api/v4/users/search", app.address))
            .header("Authorization", format!("Bearer {token}"))
            .json(&body)
            .send()
            .await
            .expect("search request");
        assert_eq!(res.status(), StatusCode::OK);
        res.json::<Value>()
            .await
            .expect("search json")
            .as_array()
            .expect("search array")
            .clone()
    }

    for scope in [
        json!({"term": target.email, "team_id": team_id}),
        json!({"term": target.email, "in_channel_id": channel_id}),
    ] {
        let member_results = search(&app, &viewer.token, scope.clone()).await;
        assert!(
            !member_results
                .iter()
                .any(|u| u["id"] == encode_mm_id(target.id)),
            "non-admin member search must not match hidden email: {member_results:?}"
        );

        let admin_results = search(&app, &admin.token, scope).await;
        assert!(
            admin_results
                .iter()
                .any(|u| { u["id"] == encode_mm_id(target.id) && u["email"] == target.email }),
            "admin member search should match email: {admin_results:?}"
        );
    }

    // Display name matching remains available to ordinary members.
    sqlx::query("UPDATE users SET display_name = $1 WHERE id = $2")
        .bind("Searchable Display Name")
        .bind(target.id)
        .execute(&app.db_pool)
        .await
        .expect("set display name");
    let display_results = search(
        &app,
        &viewer.token,
        json!({"term": "Searchable Display", "team_id": team_id}),
    )
    .await;
    assert!(display_results
        .iter()
        .any(|u| u["id"] == encode_mm_id(target.id) && u["email"] == ""));
}

#[tokio::test]
async fn guest_users_are_scoped_and_redacted() {
    let app = spawn_app().await;
    let org = insert_org(&app, "Privacy Guest Org").await;
    let guest = register_and_login(&app, org, "privacy_guest", "guest").await;
    let target = register_and_login(&app, org, "privacy_guest_target", "system_admin").await;

    let (status, body) = get_user(
        &app,
        &guest.token,
        &format!("/api/v4/users/{}", encode_mm_id(target.id)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["email"], "");
    assert_eq!(body["roles"], "system_user");
    assert_eq!(body["failed_attempts"], 0);
    assert_eq!(body["mfa_active"], false);
}
