//! J10 preferences, theme persistence, notification preferences, and custom
//! status with expiry against the real v4 routes.
//!
//! v4 read gap: no v4 status or user-profile GET exposes the current custom
//! status `text`/`emoji`/`expires_at` (`GET /users/me/status` and
//! `GET /users/{user_id}/status` return only status/manual/last_activity_at).
//! Current fields are available via the `PUT /users/me/status` snapshot,
//! `status_change`/resume WebSocket payloads, and history via
//! `GET /users/{user_id}/status/custom/recent` (legacy v1 status GETs include
//! them). Persistence and expiry clearing are asserted through the
//! `PUT /users/me/status` snapshot response contract.

use chrono::{DateTime, SecondsFormat, Utc};
use reqwest::StatusCode;
use serde_json::Value;

use crate::harness::{
    assert_no_extra_top_level_keys, assert_shape, create_org, filled, fixture, login_v4,
    register_user, TestApp,
};

fn parse_rfc3339_utc(value: &Value, path: &str) -> DateTime<Utc> {
    let raw = value
        .as_str()
        .unwrap_or_else(|| panic!("{path}: expected RFC3339 timestamp string"));
    DateTime::parse_from_rfc3339(raw)
        .unwrap_or_else(|_| panic!("{path}: invalid RFC3339 timestamp"))
        .with_timezone(&Utc)
}

fn assert_timestamp_close(actual: DateTime<Utc>, expected: DateTime<Utc>, path: &str) {
    let diff = (actual.timestamp_millis() - expected.timestamp_millis()).abs();
    assert!(
        diff <= 5,
        "{path}: timestamp differs from supplied expiry by {diff}ms"
    );
}

fn assert_millis_close(actual_ms: i64, expected: DateTime<Utc>, path: &str) {
    let diff = (actual_ms - expected.timestamp_millis()).abs();
    assert!(
        diff <= 5,
        "{path}: timestamp differs from supplied expiry by {diff}ms"
    );
}

fn find_pref<'a>(prefs: &'a Value, category: &str, name: &str) -> Option<&'a Value> {
    prefs
        .as_array()?
        .iter()
        .find(|item| item["category"] == category && item["name"] == name)
}

async fn fetch_preferences(app: &TestApp, path: &str, token: &str) -> Value {
    let response = app
        .api_client
        .get(format!("{}{}", app.address, path))
        .bearer_auth(token)
        .send()
        .await
        .unwrap_or_else(|err| panic!("GET {path}: {err}"));
    assert_eq!(StatusCode::OK, response.status(), "GET {path}");
    response.json().await.expect("preferences JSON")
}

async fn status_snapshot(app: &TestApp, token: &str) -> Value {
    let response = app
        .api_client
        .put(format!("{}/api/v4/users/me/status", app.address))
        .bearer_auth(token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("read status snapshot");
    assert_eq!(StatusCode::OK, response.status(), "status snapshot");
    response.json().await.expect("snapshot JSON")
}

#[tokio::test]
async fn j10_preferences_theme_and_notification_prefs_persist() {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, "J10 Preferences Org").await;
    let user = register_user(&app, org_id, "j10prefs").await;
    let token = login_v4(&app, &user).await;

    let update_body = filled(
        fixture("mobile.json", "preference_update_request"),
        &[("__USER_ID__", &user.mm_id)],
    );
    let update = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/preferences",
            app.address, user.mm_id
        ))
        .bearer_auth(&token)
        .json(&update_body)
        .send()
        .await
        .expect("update preferences");
    assert_eq!(StatusCode::OK, update.status());
    let update_response: Value = update.json().await.expect("preference update JSON");
    assert_shape(
        &fixture("mobile.json", "preferences_status_response"),
        &update_response,
        "preferences_status_response",
    );

    assert_eq!(update_response["status"], "OK");
    let prefs = fetch_preferences(&app, "/api/v4/users/me/preferences", &token).await;
    for item in prefs.as_array().expect("preferences array") {
        assert_shape(
            &fixture("mobile.json", "preference_response"),
            item,
            "preference_response",
        );
        assert_eq!(item["user_id"], user.mm_id);
    }
    let theme = find_pref(&prefs, "theme", "").expect("theme preference stored");
    assert_eq!(theme["value"], "{\"type\":\"light\"}");
    let push = find_pref(&prefs, "notifications", "push").expect("push preference stored");
    assert_eq!(push["value"], "all");

    let explicit = fetch_preferences(
        &app,
        &format!("/api/v4/users/{}/preferences", user.mm_id),
        &token,
    )
    .await;
    assert_eq!(
        find_pref(&explicit, "theme", "").expect("theme on explicit route")["value"],
        "{\"type\":\"light\"}"
    );

    let theme_by_category = fetch_preferences(
        &app,
        &format!("/api/v4/users/{}/preferences/theme", user.mm_id),
        &token,
    )
    .await;
    let theme_item = theme_by_category
        .as_array()
        .expect("category array")
        .iter()
        .find(|item| item["category"] == "theme" && item["name"] == "")
        .expect("theme category item");
    assert_shape(
        &fixture("mobile.json", "preference_response"),
        theme_item,
        "theme_preference_response",
    );

    let by_name = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/preferences/notifications/name/push",
            app.address, user.mm_id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .expect("get preference by name");
    assert_eq!(StatusCode::OK, by_name.status());
    let by_name_body: Value = by_name.json().await.expect("preference JSON");
    assert_shape(
        &fixture("mobile.json", "preference_response"),
        &by_name_body,
        "preference_by_name_response",
    );
    assert_eq!(by_name_body["value"], "all");

    let dark_pref = serde_json::json!([{
        "user_id": user.mm_id,
        "category": "theme",
        "name": "",
        "value": "{\"type\":\"dark\"}"
    }]);
    let dark_update = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/preferences",
            app.address, user.mm_id
        ))
        .bearer_auth(&token)
        .json(&dark_pref)
        .send()
        .await
        .expect("update dark theme");
    assert_eq!(StatusCode::OK, dark_update.status());
    let theme_by_category = fetch_preferences(
        &app,
        &format!("/api/v4/users/{}/preferences/theme", user.mm_id),
        &token,
    )
    .await;
    assert_eq!(
        find_pref(&theme_by_category, "theme", "").expect("dark theme")["value"],
        "{\"type\":\"dark\"}"
    );

    let fresh_token = login_v4(&app, &user).await;
    let persisted = fetch_preferences(&app, "/api/v4/users/me/preferences", &fresh_token).await;
    assert_eq!(
        find_pref(&persisted, "theme", "").expect("persisted after re-login")["value"],
        "{\"type\":\"dark\"}"
    );

    let delete_pref = serde_json::json!([{
        "user_id": user.mm_id,
        "category": "notifications",
        "name": "push",
        "value": "all"
    }]);
    let deleted = app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/preferences/delete",
            app.address, user.mm_id
        ))
        .bearer_auth(&token)
        .json(&delete_pref)
        .send()
        .await
        .expect("delete preference");
    assert_eq!(StatusCode::OK, deleted.status());
    let after_delete: Value = deleted.json().await.expect("delete JSON");
    assert_shape(
        &fixture("mobile.json", "preferences_status_response"),
        &after_delete,
        "delete_preferences_response",
    );
    let prefs = fetch_preferences(&app, "/api/v4/users/me/preferences", &token).await;
    assert!(
        find_pref(&prefs, "notifications", "push").is_none(),
        "deleted preference is absent"
    );
}

#[tokio::test]
async fn j10_custom_status_expiry_and_clear() {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, "J10 Custom Status Org").await;
    let user = register_user(&app, org_id, "j10status").await;
    let token = login_v4(&app, &user).await;

    let status_update_fixture = fixture("mobile.json", "status_update_response");
    let custom_status_fixture = fixture("mobile.json", "custom_status_response");
    let presence = app
        .api_client
        .put(format!("{}/api/v4/users/me/status", app.address))
        .bearer_auth(&token)
        .json(&serde_json::json!({"status": "away"}))
        .send()
        .await
        .expect("set away presence");
    assert_eq!(StatusCode::OK, presence.status());
    let presence_body: Value = presence.json().await.expect("presence JSON");
    assert_shape(
        &status_update_fixture,
        &presence_body,
        "status_update_response",
    );
    assert_no_extra_top_level_keys(
        &status_update_fixture,
        &presence_body,
        "status_update_response",
    );
    assert_eq!(presence_body["status"], "away");

    let future_expires_at =
        DateTime::<Utc>::from_timestamp(Utc::now().timestamp() + 3600, 0).expect("future expiry");
    let future_expires_raw = future_expires_at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let custom_request = filled(
        fixture("mobile.json", "custom_status_request"),
        &[("__EXPIRES_AT__", &future_expires_raw)],
    );
    let set_custom = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/status/custom",
            app.address, user.mm_id
        ))
        .bearer_auth(&token)
        .json(&custom_request)
        .send()
        .await
        .expect("set custom status");
    assert_eq!(StatusCode::OK, set_custom.status());
    let custom_body: Value = set_custom.json().await.expect("custom status JSON");
    assert_shape(
        &custom_status_fixture,
        &custom_body,
        "custom_status_response",
    );
    assert_no_extra_top_level_keys(
        &custom_status_fixture,
        &custom_body,
        "custom_status_response",
    );
    assert_eq!(custom_body["emoji"], ":coffee:");
    assert_eq!(custom_body["text"], "Focus mode");
    assert_eq!(custom_body["duration"], "date_and_time");
    assert_timestamp_close(
        parse_rfc3339_utc(
            &custom_body["expires_at"],
            "custom_status_response.expires_at",
        ),
        future_expires_at,
        "custom_status_response.expires_at",
    );

    let recent = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/status/custom/recent",
            app.address, user.mm_id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .expect("recent custom statuses");
    assert_eq!(StatusCode::OK, recent.status());
    let recent_body: Value = recent.json().await.expect("recent JSON");
    let recent_item = recent_body
        .as_array()
        .expect("recent array")
        .iter()
        .find(|item| item["text"] == "Focus mode")
        .expect("recent custom status recorded");
    assert_shape(
        &custom_status_fixture,
        recent_item,
        "recent_custom_status_response",
    );
    assert_no_extra_top_level_keys(
        &custom_status_fixture,
        recent_item,
        "recent_custom_status_response",
    );
    assert_eq!(recent_item["emoji"], ":coffee:");
    assert_eq!(recent_item["duration"], "date_and_time");
    assert_timestamp_close(
        parse_rfc3339_utc(
            &recent_item["expires_at"],
            "recent_custom_status_response.expires_at",
        ),
        future_expires_at,
        "recent_custom_status_response.expires_at",
    );

    // Snapshot response contract exposes current custom status fields even
    // though no v4 status or user-profile GET does.
    let snapshot_body = status_snapshot(&app, &token).await;
    assert_no_extra_top_level_keys(
        &status_update_fixture,
        &snapshot_body,
        "persisted_custom_status_snapshot",
    );
    assert_eq!(snapshot_body["status"], "away");
    assert_eq!(snapshot_body["text"], "Focus mode");
    assert_eq!(snapshot_body["emoji"], ":coffee:");
    assert_millis_close(
        snapshot_body["expires_at"]
            .as_i64()
            .expect("snapshot expires_at ms"),
        future_expires_at,
        "persisted_custom_status_snapshot.expires_at",
    );

    let expired_at =
        DateTime::<Utc>::from_timestamp(Utc::now().timestamp() - 5, 0).expect("past expiry");
    let expired_raw = expired_at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let expired_request = filled(
        fixture("mobile.json", "custom_status_request"),
        &[("__EXPIRES_AT__", &expired_raw)],
    );
    let set_expired = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/status/custom",
            app.address, user.mm_id
        ))
        .bearer_auth(&token)
        .json(&expired_request)
        .send()
        .await
        .expect("set already-expired custom status");
    assert_eq!(StatusCode::OK, set_expired.status());
    let expired_body: Value = set_expired
        .json()
        .await
        .expect("expired custom status JSON");
    assert_eq!(expired_body["text"], "Focus mode");
    assert_timestamp_close(
        parse_rfc3339_utc(&expired_body["expires_at"], "expired_status.expires_at"),
        expired_at,
        "expired_status.expires_at",
    );

    // This update triggers fetch_user_status_snapshot -> expired-status cleanup.
    let clear_trigger = app
        .api_client
        .put(format!("{}/api/v4/users/me/status", app.address))
        .bearer_auth(&token)
        .json(&serde_json::json!({"status": "online"}))
        .send()
        .await
        .expect("trigger expiry cleanup");
    assert_eq!(StatusCode::OK, clear_trigger.status());
    let clear_body: Value = clear_trigger.json().await.expect("status JSON");
    assert_shape(
        &status_update_fixture,
        &clear_body,
        "expired_status_update_response",
    );
    assert_no_extra_top_level_keys(
        &status_update_fixture,
        &clear_body,
        "expired_status_update_response",
    );
    assert_eq!(clear_body["status"], "online");
    assert!(clear_body["text"].is_null());
    assert!(clear_body["emoji"].is_null());
    assert!(clear_body["expires_at"].is_null());

    let no_expiry = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/status/custom",
            app.address, user.mm_id
        ))
        .bearer_auth(&token)
        .json(&serde_json::json!({
            "emoji": ":wave:",
            "text": "Back soon",
            "duration": "dont_clear"
        }))
        .send()
        .await
        .expect("set persistent custom status");
    assert_eq!(StatusCode::OK, no_expiry.status());
    let no_expiry_body: Value = no_expiry.json().await.expect("custom status JSON");
    assert_eq!(no_expiry_body["text"], "Back soon");
    assert_eq!(no_expiry_body["emoji"], ":wave:");
    assert_eq!(no_expiry_body["duration"], "dont_clear");
    assert!(
        no_expiry_body.get("expires_at").is_none(),
        "dont_clear custom status omits expires_at"
    );

    let persistent_body = status_snapshot(&app, &token).await;
    assert_no_extra_top_level_keys(
        &status_update_fixture,
        &persistent_body,
        "persistent_custom_status_snapshot",
    );
    assert_eq!(persistent_body["status"], "online");
    assert_eq!(persistent_body["text"], "Back soon");
    assert_eq!(persistent_body["emoji"], ":wave:");
    assert!(persistent_body["expires_at"].is_null());

    let clear_custom = app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/status/custom",
            app.address, user.mm_id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .expect("clear custom status");
    assert_eq!(StatusCode::OK, clear_custom.status());
    let clear_custom_body: Value = clear_custom.json().await.expect("clear JSON");
    assert_shape(
        &fixture("mobile.json", "preferences_status_response"),
        &clear_custom_body,
        "clear_custom_status_response",
    );
    assert_eq!(clear_custom_body["status"], "OK");

    let cleared_body = status_snapshot(&app, &token).await;
    assert_shape(
        &status_update_fixture,
        &cleared_body,
        "cleared_custom_status_snapshot",
    );
    assert_no_extra_top_level_keys(
        &status_update_fixture,
        &cleared_body,
        "cleared_custom_status_snapshot",
    );
    assert!(cleared_body["text"].is_null());
    assert!(cleared_body["emoji"].is_null());
    assert!(cleared_body["expires_at"].is_null());
}
