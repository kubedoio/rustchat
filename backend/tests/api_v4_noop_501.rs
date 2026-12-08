#![allow(clippy::needless_borrows_for_generic_args)]
//! Regression tests for E1-T2: success-shaped no-ops must return the standard
//! capability-manifest 501 instead of an empty `200`.

use crate::common::spawn_app;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

const DETAIL_SESSIONS: &str = "user_sessions";
const DETAIL_TOKENS: &str = "personal_access_tokens";
const DETAIL_ACK: &str = "post_acknowledgements";

async fn setup_user(app: &common::TestApp) -> (String, String) {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Noop 501 Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("Failed to create organization");

    let username = format!("noop{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = "Password123!";

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Noop 501",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("Failed to register user.");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("Failed to log in.");

    assert_eq!(200, login.status().as_u16());
    let token = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .unwrap()
        .to_string();

    let me: Value = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("Failed to fetch current user.")
        .json()
        .await
        .expect("current user should be JSON");

    let user_id = me["id"]
        .as_str()
        .expect("current user id should be present")
        .to_string();

    (token, user_id)
}

async fn assert_unsupported(response: reqwest::Response, detailed_error: &str) {
    assert_eq!(501, response.status().as_u16());
    assert_eq!(
        Some("unsupported"),
        response
            .headers()
            .get("x-mm-compat")
            .and_then(|value| value.to_str().ok()),
        "unsupported routes must advertise x-mm-compat: unsupported"
    );

    let body: Value = response.json().await.expect("response should be JSON");
    assert_eq!(
        body,
        json!({
            "id": "api.context.501",
            "message": "This endpoint is not implemented on this server",
            "detailed_error": detailed_error,
            "request_id": "",
            "status_code": 501
        })
    );
}

#[tokio::test]
async fn session_routes_return_standard_501() {
    let app = spawn_app().await;
    let (token, user_id) = setup_user(&app).await;
    let auth = format!("Bearer {token}");

    let get_routes = [
        "/api/v4/users/me/sessions".to_string(),
        format!("/api/v4/users/{user_id}/sessions"),
    ];
    let post_routes = [
        format!("/api/v4/users/{user_id}/sessions/revoke"),
        format!("/api/v4/users/{user_id}/sessions/revoke/all"),
        "/api/v4/users/sessions/revoke/all".to_string(),
    ];

    for path in get_routes {
        let response = app
            .api_client
            .get(format!("{}{path}", app.address))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap();
        assert_unsupported(response, DETAIL_SESSIONS).await;
    }

    for path in post_routes {
        let response = app
            .api_client
            .post(format!("{}{path}", app.address))
            .header("Authorization", &auth)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_unsupported(response, DETAIL_SESSIONS).await;
    }
}

#[tokio::test]
async fn token_routes_return_standard_501() {
    let app = spawn_app().await;
    let (token, user_id) = setup_user(&app).await;
    let auth = format!("Bearer {token}");

    let get_routes = [
        format!("/api/v4/users/{user_id}/tokens"),
        "/api/v4/users/tokens".to_string(),
        "/api/v4/users/tokens/token123".to_string(),
    ];
    let post_routes = [
        "/api/v4/users/tokens/revoke".to_string(),
        "/api/v4/users/tokens/disable".to_string(),
        "/api/v4/users/tokens/enable".to_string(),
        "/api/v4/users/tokens/search".to_string(),
    ];

    for path in get_routes {
        let response = app
            .api_client
            .get(format!("{}{path}", app.address))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap();
        assert_unsupported(response, DETAIL_TOKENS).await;
    }

    for path in post_routes {
        let response = app
            .api_client
            .post(format!("{}{path}", app.address))
            .header("Authorization", &auth)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_unsupported(response, DETAIL_TOKENS).await;
    }
}

#[tokio::test]
async fn post_ack_route_returns_standard_501() {
    let app = spawn_app().await;
    let (token, _user_id) = setup_user(&app).await;

    let response = app
        .api_client
        .post(format!(
            "{}/api/v4/posts/{}/ack",
            app.address,
            Uuid::new_v4()
        ))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();

    assert_unsupported(response, DETAIL_ACK).await;
}
