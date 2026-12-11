//! E1-T2b contract tests for the mobile device registration routes and the
//! notification acknowledgement stub.
//!
//! The device routes are a real (if deliberately forgiving) implementation, so
//! these tests pin the persisted `user_devices` state, the idempotent upsert,
//! the mobile-tolerance behaviour for bad bodies and per-user delete scoping.
//! `POST /notifications/ack` must return the standard capability 501.

use reqwest::header::CONTENT_TYPE;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

const STANDARD_501_MESSAGE: &str = "This endpoint is not implemented on this server";

struct Member {
    id: Uuid,
    email: String,
    password: String,
}

async fn register_member(app: &TestApp, prefix: &str) -> Member {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Device Contracts Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");

    let username = format!("{prefix}{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Device Contracts",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register member");
    assert_eq!(200, response.status().as_u16());

    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("read registered member");

    Member {
        id,
        email,
        password,
    }
}

async fn v4_login(app: &TestApp, member: &Member) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": member.email, "password": member.password}))
        .send()
        .await
        .expect("v4 login");
    assert_eq!(200, response.status().as_u16());

    response
        .headers()
        .get("Token")
        .expect("v4 login returns a Token header")
        .to_str()
        .expect("token header is valid ASCII")
        .to_string()
}

async fn attach(app: &TestApp, access: &str, body: Value) -> reqwest::Response {
    app.api_client
        .post(format!("{}/api/v4/users/sessions/device", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .json(&body)
        .send()
        .await
        .expect("POST /users/sessions/device")
}

async fn update(app: &TestApp, access: &str, body: Value) -> reqwest::Response {
    app.api_client
        .put(format!("{}/api/v4/users/sessions/device", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .json(&body)
        .send()
        .await
        .expect("PUT /users/sessions/device")
}

async fn detach(app: &TestApp, access: &str, device_id: &str) -> reqwest::Response {
    app.api_client
        .delete(format!("{}/api/v4/users/sessions/device", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"device_id": device_id}))
        .send()
        .await
        .expect("DELETE /users/sessions/device")
}

type DeviceRow = (String, Option<String>, Option<String>);

async fn device_rows(app: &TestApp, user_id: Uuid) -> Vec<DeviceRow> {
    sqlx::query_as(
        "SELECT device_id, token, platform FROM user_devices WHERE user_id = $1 ORDER BY device_id",
    )
    .bind(user_id)
    .fetch_all(&app.db_pool)
    .await
    .expect("read user_devices rows")
}

async fn device_row_count(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM user_devices WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("count user_devices rows")
}

fn assert_ok_status(body: Value) {
    assert_eq!(body, json!({"status": "OK"}));
}

async fn assert_bad_request(response: reqwest::Response) {
    assert_eq!(400, response.status().as_u16());
    let body: Value = response.json().await.expect("400 body is JSON");
    assert_eq!(body["error"]["code"], json!("BAD_REQUEST"));
}

async fn assert_standard_501(response: reqwest::Response, detailed_error: &str) {
    assert_eq!(501, response.status().as_u16());
    assert_eq!(
        Some("application/json"),
        response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        "standard 501 responses use the JSON content type"
    );
    assert_eq!(
        Some("unsupported"),
        response
            .headers()
            .get("x-mm-compat")
            .and_then(|value| value.to_str().ok()),
        "unsupported routes advertise x-mm-compat: unsupported"
    );

    let body: Value = response.json().await.expect("501 body is JSON");
    assert_eq!(
        body,
        json!({
            "id": "api.context.501",
            "message": STANDARD_501_MESSAGE,
            "detailed_error": detailed_error,
            "request_id": "",
            "status_code": 501
        }),
        "body must match the exact standard capability-manifest 501 shape"
    );
}

#[tokio::test]
async fn post_device_attach_persists_the_authenticated_users_device() {
    let app = spawn_app().await;
    let member = register_member(&app, "devattach").await;
    let access = v4_login(&app, &member).await;

    let response = attach(
        &app,
        &access,
        json!({
            "device_id": "android_rn-v2:TESTTOKEN",
            "token": "optional",
            "platform": "android"
        }),
    )
    .await;
    assert_eq!(200, response.status().as_u16());
    assert_ok_status(response.json().await.expect("attach body is JSON"));

    assert_eq!(
        device_rows(&app, member.id).await,
        vec![(
            "android_rn-v2:TESTTOKEN".to_string(),
            Some("TESTTOKEN".to_string()),
            Some("android".to_string())
        )],
        "the embedded FCM token and prefix-derived platform are stored"
    );
}

#[tokio::test]
async fn post_device_attach_is_an_idempotent_upsert() {
    let app = spawn_app().await;
    let member = register_member(&app, "devupsert").await;
    let access = v4_login(&app, &member).await;
    let body = json!({
        "device_id": "android_rn-v2:TESTTOKEN",
        "token": "optional",
        "platform": "android"
    });

    let first = attach(&app, &access, body.clone()).await;
    assert_eq!(200, first.status().as_u16());
    let first_id: Uuid =
        sqlx::query_scalar("SELECT id FROM user_devices WHERE user_id = $1 AND device_id = $2")
            .bind(member.id)
            .bind("android_rn-v2:TESTTOKEN")
            .fetch_one(&app.db_pool)
            .await
            .expect("first device row");

    let second = attach(&app, &access, body).await;
    assert_eq!(200, second.status().as_u16());
    assert_ok_status(second.json().await.expect("second attach body is JSON"));

    assert_eq!(
        1,
        device_row_count(&app, member.id).await,
        "re-attaching the same device updates instead of inserting"
    );
    let second_id: Uuid =
        sqlx::query_scalar("SELECT id FROM user_devices WHERE user_id = $1 AND device_id = $2")
            .bind(member.id)
            .bind("android_rn-v2:TESTTOKEN")
            .fetch_one(&app.db_pool)
            .await
            .expect("second device row");
    assert_eq!(first_id, second_id, "the upsert keeps the original row");
}

#[tokio::test]
async fn put_device_updates_the_token_and_last_seen_at() {
    let app = spawn_app().await;
    let member = register_member(&app, "devput").await;
    let access = v4_login(&app, &member).await;

    let attach_response = attach(
        &app,
        &access,
        json!({"device_id": "device-put", "token": "token-a"}),
    )
    .await;
    assert_eq!(200, attach_response.status().as_u16());

    sqlx::query(
        "UPDATE user_devices SET last_seen_at = NOW() - INTERVAL '1 hour' \
         WHERE user_id = $1 AND device_id = $2",
    )
    .bind(member.id)
    .bind("device-put")
    .execute(&app.db_pool)
    .await
    .expect("backdate last_seen_at");
    let before: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT last_seen_at FROM user_devices WHERE user_id = $1 AND device_id = $2",
    )
    .bind(member.id)
    .bind("device-put")
    .fetch_one(&app.db_pool)
    .await
    .expect("read backdated last_seen_at");

    let response = update(
        &app,
        &access,
        json!({"device_id": "device-put", "token": "token-b", "platform": "android"}),
    )
    .await;
    assert_eq!(200, response.status().as_u16());
    assert_ok_status(response.json().await.expect("update body is JSON"));

    let (token, last_seen_at): (Option<String>, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT token, last_seen_at FROM user_devices WHERE user_id = $1 AND device_id = $2",
    )
    .bind(member.id)
    .bind("device-put")
    .fetch_one(&app.db_pool)
    .await
    .expect("read updated device row");

    assert_eq!(Some("token-b".to_string()), token, "PUT replaces the token");
    assert!(
        last_seen_at > before,
        "PUT refreshes last_seen_at ({last_seen_at} should be after {before})"
    );
}

#[tokio::test]
async fn invalid_device_bodies_return_400_without_creating_a_row() {
    let app = spawn_app().await;
    let member = register_member(&app, "devtolerant").await;
    let access = v4_login(&app, &member).await;
    let endpoint = format!("{}/api/v4/users/sessions/device", app.address);

    let malformed = app
        .api_client
        .post(endpoint.as_str())
        .header("Authorization", format!("Bearer {access}"))
        .header(CONTENT_TYPE, "application/json")
        .body("{not valid json")
        .send()
        .await
        .expect("malformed device request");
    assert_bad_request(malformed).await;

    let empty = app
        .api_client
        .post(endpoint.as_str())
        .header("Authorization", format!("Bearer {access}"))
        .header(CONTENT_TYPE, "application/json")
        .body("")
        .send()
        .await
        .expect("empty device request");
    assert_bad_request(empty).await;

    let missing = app
        .api_client
        .post(endpoint.as_str())
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({}))
        .send()
        .await
        .expect("device request without device_id");
    assert_bad_request(missing).await;

    let blank = app
        .api_client
        .post(endpoint.as_str())
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"device_id": ""}))
        .send()
        .await
        .expect("device request with an empty device_id");
    assert_bad_request(blank).await;

    let whitespace = app
        .api_client
        .post(endpoint.as_str())
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"device_id": "  \t "}))
        .send()
        .await
        .expect("device request with a whitespace-only device_id");
    assert_bad_request(whitespace).await;

    assert_eq!(
        0,
        device_row_count(&app, member.id).await,
        "rejected bodies must not register a device"
    );

    let padded = attach(
        &app,
        &access,
        json!({"device_id": "  android_rn-v2:TRIMMED  "}),
    )
    .await;
    assert_eq!(200, padded.status().as_u16());
    assert_ok_status(padded.json().await.expect("padded attach body is JSON"));
    assert_eq!(
        device_rows(&app, member.id).await,
        vec![(
            "android_rn-v2:TRIMMED".to_string(),
            Some("TRIMMED".to_string()),
            Some("android".to_string())
        )],
        "the accepted device_id is trimmed before storage"
    );
}

#[tokio::test]
async fn delete_device_removes_only_the_named_device() {
    let app = spawn_app().await;
    let member = register_member(&app, "devdelete").await;
    let access = v4_login(&app, &member).await;

    for device_id in ["device-a", "device-b"] {
        let response = attach(&app, &access, json!({"device_id": device_id})).await;
        assert_eq!(200, response.status().as_u16());
    }

    let response = detach(&app, &access, "device-a").await;
    assert_eq!(200, response.status().as_u16());
    assert_ok_status(response.json().await.expect("detach body is JSON"));

    let rows = device_rows(&app, member.id).await;
    assert_eq!(
        rows,
        vec![("device-b".to_string(), None, Some("unknown".to_string()))],
        "only the named device is removed"
    );
}

#[tokio::test]
async fn delete_device_does_not_touch_another_users_matching_device_id() {
    let app = spawn_app().await;
    let first = register_member(&app, "devowner1").await;
    let second = register_member(&app, "devowner2").await;
    let first_access = v4_login(&app, &first).await;
    let second_access = v4_login(&app, &second).await;

    for access in [&first_access, &second_access] {
        let response = attach(&app, access, json!({"device_id": "shared-device"})).await;
        assert_eq!(200, response.status().as_u16());
    }

    let response = detach(&app, &first_access, "shared-device").await;
    assert_eq!(200, response.status().as_u16());

    assert_eq!(
        0,
        device_row_count(&app, first.id).await,
        "the caller's device is deleted"
    );
    assert_eq!(
        1,
        device_row_count(&app, second.id).await,
        "another user's device with the same device_id survives"
    );
    assert_eq!(
        device_rows(&app, second.id).await,
        vec![(
            "shared-device".to_string(),
            None,
            Some("unknown".to_string())
        )]
    );
}

#[tokio::test]
async fn device_routes_reject_unauthenticated_requests() {
    let app = spawn_app().await;
    let anonymous = reqwest::Client::new();
    let endpoint = format!("{}/api/v4/users/sessions/device", app.address);

    let post = anonymous
        .post(endpoint.as_str())
        .json(&json!({"device_id": "anonymous"}))
        .send()
        .await
        .expect("anonymous device attach");
    assert_eq!(401, post.status().as_u16());

    let put = anonymous
        .put(endpoint.as_str())
        .json(&json!({"device_id": "anonymous"}))
        .send()
        .await
        .expect("anonymous device update");
    assert_eq!(401, put.status().as_u16());

    let delete = anonymous
        .delete(endpoint.as_str())
        .json(&json!({"device_id": "anonymous"}))
        .send()
        .await
        .expect("anonymous device detach");
    assert_eq!(401, delete.status().as_u16());
}

#[tokio::test]
async fn delete_unknown_device_is_an_idempotent_success() {
    let app = spawn_app().await;
    let member = register_member(&app, "devunknown").await;
    let access = v4_login(&app, &member).await;

    let response = detach(&app, &access, "missing-device").await;
    assert_eq!(200, response.status().as_u16());
    assert_ok_status(response.json().await.expect("unknown detach body is JSON"));
    assert_eq!(
        0,
        device_row_count(&app, member.id).await,
        "deleting an unknown device must not create a row"
    );
}

#[tokio::test]
async fn system_notifications_ack_returns_the_standard_501() {
    let app = spawn_app().await;
    let member = register_member(&app, "devack").await;
    let access = v4_login(&app, &member).await;

    let response = app
        .api_client
        .post(format!("{}/api/v4/notifications/ack", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"notification_id": "anything"}))
        .send()
        .await
        .expect("POST /notifications/ack");

    assert_standard_501(response, "notifications_ack").await;
}
