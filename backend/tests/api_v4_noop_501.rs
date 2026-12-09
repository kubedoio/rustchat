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
const DETAIL_LDAP: &str =
    "LDAP endpoints are available but backend LDAP operations are not implemented.";
const DETAIL_CUSTOM_PROFILE: &str =
    "The compatibility surface is present, but this operation is not implemented in this build.";
const DETAIL_FALLBACK: &str =
    "The requested Mattermost v4 endpoint is not available in this build.";

async fn setup_user(app: &common::TestApp) -> (String, String, String) {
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

    (token, user_id, email)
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
    let (token, _user_id, _email) = setup_user(&app).await;
    let auth = format!("Bearer {token}");

    // These handlers always answer 501, so the path id is irrelevant. A fixed
    // placeholder avoids CodeQL treating the returned user id as sensitive data
    // flowing into the request URL.
    let get_routes = [
        "/api/v4/users/me/sessions".to_string(),
        "/api/v4/users/placeholder-user/sessions".to_string(),
    ];
    let post_routes = [
        "/api/v4/users/placeholder-user/sessions/revoke".to_string(),
        "/api/v4/users/placeholder-user/sessions/revoke/all".to_string(),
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
    let (token, _user_id, _email) = setup_user(&app).await;
    let auth = format!("Bearer {token}");

    let get_routes = [
        "/api/v4/users/placeholder-user/tokens".to_string(),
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
    let (token, _user_id, _email) = setup_user(&app).await;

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

#[tokio::test]
async fn legacy_helpers_and_fallback_are_normalized_to_standard_501() {
    let app = spawn_app().await;
    let (token, _user_id, email) = setup_user(&app).await;

    // Legacy `stub_not_implemented` route (LDAP).
    let ldap_response = app
        .api_client
        .post(format!("{}/api/v4/ldap/test", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_unsupported(ldap_response, DETAIL_LDAP).await;

    // Legacy `mm_not_implemented` route (custom profile fields) needs a
    // system-manager role, so promote the user and re-login for a fresh token.
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("Failed to promote user to system_admin");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": "Password123!"}))
        .send()
        .await
        .expect("Failed to log in as system admin");
    assert_eq!(200, login.status().as_u16());
    let admin_token = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .unwrap()
        .to_string();

    let custom_profile_response = app
        .api_client
        .post(format!(
            "{}/api/v4/custom_profile_attributes/fields",
            app.address
        ))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "Department", "type": "text"}))
        .send()
        .await
        .unwrap();
    assert_unsupported(custom_profile_response, DETAIL_CUSTOM_PROFILE).await;

    // Router fallback for an unknown v4 route.
    let fallback_response = app
        .api_client
        .get(format!("{}/api/v4/this-route-does-not-exist", app.address))
        .send()
        .await
        .unwrap();
    assert_unsupported(fallback_response, DETAIL_FALLBACK).await;

    // A normal 200 route still advertises the generic compatibility marker.
    let ok_response = app
        .api_client
        .get(format!("{}/api/v4/config/client?format=old", app.address))
        .send()
        .await
        .unwrap();
    assert_eq!(200, ok_response.status().as_u16());
    assert_eq!(
        Some("1"),
        ok_response
            .headers()
            .get("x-mm-compat")
            .and_then(|value| value.to_str().ok()),
        "non-501 v4 routes must advertise x-mm-compat: 1"
    );
}
