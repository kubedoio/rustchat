#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for two terms-of-service routes.
//!
//! These routes are **RustChat extensions**: Mattermost 9.5 only exposes
//! `GET`/`POST /terms_of_service` and records acceptance at
//! `POST /users/{user_id}/terms_of_service`. The tests therefore pin the
//! extension's envelope and persisted effect rather than a Mattermost contract.

use crate::common::spawn_app;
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
}

async fn register_and_login(
    app: &common::TestApp,
    org: Uuid,
    username: &str,
    role: &str,
) -> AuthSession {
    let email = format!("{username}@example.com");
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
        .bind(&email)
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

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": "Password123!"}))
        .send()
        .await
        .expect("failed to log in");
    assert_eq!(200, login.status().as_u16(), "login should succeed");
    let access = login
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
        .bind("ToS Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let root = register_and_login(&app, org, "tosroot", "system_admin").await;
    let member = register_and_login(&app, org, "tosmember", "member").await;

    Fixture { app, root, member }
}

async fn insert_terms(app: &common::TestApp, is_active: bool, creator: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO terms_of_service \
             (id, version, title, content, summary, is_active, effective_date, created_by) \
         VALUES ($1, $2, 'Terms', 'Terms content', NULL, $3, NOW(), $4) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(format!("v-{}", Uuid::new_v4()))
    .bind(is_active)
    .bind(creator)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert terms of service")
}

async fn terms_exist(app: &common::TestApp, terms: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM terms_of_service WHERE id = $1)")
        .bind(terms)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read terms of service")
}

async fn acceptance_count(app: &common::TestApp, user: Uuid, terms: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_terms_acceptance WHERE user_id = $1 AND terms_id = $2",
    )
    .bind(user)
    .bind(terms)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to count terms acceptances")
}

#[tokio::test]
async fn accept_terms_contract() {
    let f = spawn_fixture().await;

    let terms = insert_terms(&f.app, false, f.root.subject).await;
    let accepted = f
        .app
        .api_client
        .post(format!("{}/api/v4/terms_of_service/accept", f.app.address))
        .header("Authorization", bearer(&f.member))
        .json(&json!({"terms_id": terms}))
        .send()
        .await
        .expect("terms acceptance failed");
    assert_eq!(200, accepted.status().as_u16());
    assert_eq!(
        accepted.json::<Value>().await.expect("invalid body"),
        json!({"success": true, "message": "Terms accepted successfully"})
    );
    assert_eq!(acceptance_count(&f.app, f.member.subject, terms).await, 1);

    // Re-accepting updates the existing row instead of inserting a duplicate.
    let repeated = f
        .app
        .api_client
        .post(format!("{}/api/v4/terms_of_service/accept", f.app.address))
        .header("Authorization", bearer(&f.member))
        .json(&json!({"terms_id": terms}))
        .send()
        .await
        .expect("repeated terms acceptance failed");
    assert_eq!(200, repeated.status().as_u16());
    assert_eq!(acceptance_count(&f.app, f.member.subject, terms).await, 1);

    // Unknown terms ids are 404.
    let unknown = f
        .app
        .api_client
        .post(format!("{}/api/v4/terms_of_service/accept", f.app.address))
        .header("Authorization", bearer(&f.member))
        .json(&json!({"terms_id": Uuid::new_v4()}))
        .send()
        .await
        .expect("unknown terms acceptance failed");
    assert_eq!(404, unknown.status().as_u16());

    // Acceptance requires a session.
    let anonymous = reqwest::Client::new()
        .post(format!("{}/api/v4/terms_of_service/accept", f.app.address))
        .json(&json!({"terms_id": terms}))
        .send()
        .await
        .expect("anonymous terms acceptance failed");
    assert_eq!(401, anonymous.status().as_u16());
}

#[tokio::test]
async fn delete_terms_contract() {
    let f = spawn_fixture().await;

    // Terms management is system-admin only.
    let inactive = insert_terms(&f.app, false, f.root.subject).await;
    let forbidden = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/terms_of_service/{}",
            f.app.address, inactive
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("non-admin terms delete failed");
    assert_eq!(403, forbidden.status().as_u16());
    assert!(terms_exist(&f.app, inactive).await);

    // An inactive version is deleted with the extension's success envelope.
    let deleted = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/terms_of_service/{}",
            f.app.address, inactive
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("terms delete failed");
    assert_eq!(200, deleted.status().as_u16());
    assert_eq!(
        deleted.json::<Value>().await.expect("invalid body"),
        json!({"success": true})
    );
    assert!(!terms_exist(&f.app, inactive).await);

    // The active version cannot be deleted until it is deactivated; validation
    // errors map to 422 in RustChat.
    let active = insert_terms(&f.app, true, f.root.subject).await;
    let blocked = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/terms_of_service/{}",
            f.app.address, active
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("active terms delete failed");
    assert_eq!(422, blocked.status().as_u16());
    assert!(terms_exist(&f.app, active).await);
}
