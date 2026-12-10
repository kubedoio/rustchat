#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract test for `DELETE /api/v4/emoji/{emoji_id}`.
//!
//! The route soft-deletes a custom emoji after checking ownership. This test
//! also guards the `custom_emojis` update trigger: before the accompanying
//! migration any UPDATE on the table aborted with
//! `record "new" has no field "updated_at"`, so the soft delete returned 500.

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

    let login_res = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": "Password123!"}))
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
        .bind("Emoji Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let root = register_and_login(
        &app,
        org,
        "emojitroot",
        "emojitroot@example.com",
        "system_admin",
    )
    .await;
    let member = register_and_login(
        &app,
        org,
        "emojitmember",
        "emojitmember@example.com",
        "member",
    )
    .await;
    let target = register_and_login(
        &app,
        org,
        "emojittarget",
        "emojittarget@example.com",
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

async fn insert_emoji(app: &common::TestApp, name: &str, creator: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO custom_emojis (id, name, creator_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(creator)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert custom emoji")
}

async fn delete_emoji(
    app: &common::TestApp,
    caller: &AuthSession,
    emoji: Uuid,
) -> reqwest::Response {
    app.api_client
        .delete(format!(
            "{}/api/v4/emoji/{}",
            app.address,
            encode_mm_id(emoji)
        ))
        .header("Authorization", bearer(caller))
        .send()
        .await
        .expect("emoji delete failed")
}

/// Returns `(row_exists, delete_at_is_set)` for the emoji id.
async fn emoji_state(app: &common::TestApp, emoji: Uuid) -> (bool, bool) {
    sqlx::query_as(
        "SELECT EXISTS(SELECT 1 FROM custom_emojis WHERE id = $1), \
                COALESCE((SELECT delete_at IS NOT NULL FROM custom_emojis WHERE id = $1), false)",
    )
    .bind(emoji)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to read emoji state")
}

#[tokio::test]
async fn delete_emoji_contract() {
    let f = spawn_fixture().await;

    // The creator can soft-delete their own emoji: the row survives, gets a
    // delete_at timestamp, and the response is the status-only envelope.
    let own = insert_emoji(&f.app, "contract_own_emoji", f.member.subject).await;
    let deleted = delete_emoji(&f.app, &f.member, own).await;
    assert_eq!(200, deleted.status().as_u16());
    assert_eq!(
        deleted.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    assert_eq!(emoji_state(&f.app, own).await, (true, true));

    // Another plain member cannot delete someone else's emoji.
    let foreign = insert_emoji(&f.app, "contract_foreign_emoji", f.target.subject).await;
    let forbidden = delete_emoji(&f.app, &f.member, foreign).await;
    assert_eq!(403, forbidden.status().as_u16());
    assert_eq!(emoji_state(&f.app, foreign).await, (true, false));

    // A system admin may delete another user's emoji.
    let admin = delete_emoji(&f.app, &f.root, foreign).await;
    assert_eq!(200, admin.status().as_u16());
    assert_eq!(emoji_state(&f.app, foreign).await, (true, true));

    // Unknown ids are 404, matching Mattermost's GetEmoji ordering.
    let unknown = delete_emoji(&f.app, &f.root, Uuid::new_v4()).await;
    assert_eq!(404, unknown.status().as_u16());
}
