//! J10 preferences, theme persistence, notification preferences, and custom
//! status validation, expiry, recent history, and clearing against the real v4
//! routes.
use crate::harness::{
    assert_no_extra_top_level_keys, assert_shape, create_org, filled, fixture, login_v4,
    register_user, TestApp,
};
use chrono::{DateTime, SecondsFormat, Utc};
use reqwest::StatusCode;
use serde_json::{json, Value};
fn assert_shape_exact(fixture_value: &Value, actual: &Value, path: &str) {
    assert_shape(fixture_value, actual, path);
    assert_no_extra_top_level_keys(fixture_value, actual, path);
}
fn assert_status_payload(fixture_status: &Value, body: &Value, path: &str) {
    assert_shape_exact(fixture_status, body, path);
    let object = body.as_object().expect("status object");
    for field in ["text", "emoji", "expires_at"] {
        assert!(
            !object.contains_key(field),
            "{path}: status object must not include {field}"
        );
    }
}
fn find_pref<'a>(prefs: &'a Value, category: &str, name: &str) -> Option<&'a Value> {
    prefs
        .as_array()?
        .iter()
        .find(|item| item["category"] == category && item["name"] == name)
}
async fn get_json(app: &TestApp, path: &str, token: &str) -> Value {
    let response = app
        .api_client
        .get(format!("{}{}", app.address, path))
        .bearer_auth(token)
        .send()
        .await
        .unwrap_or_else(|_| panic!("GET request failed"));
    assert_eq!(StatusCode::OK, response.status());
    let body: Value = response
        .json()
        .await
        .unwrap_or_else(|_| panic!("GET JSON decode failed"));
    body
}
async fn assert_pref(
    app: &TestApp,
    path: &str,
    token: &str,
    category: &str,
    name: &str,
    value: &str,
) {
    let prefs = get_json(app, path, token).await;
    let item = find_pref(&prefs, category, name)
        .unwrap_or_else(|| panic!("preference {category}/{name} missing"));
    assert_eq!(item["value"], value);
}
fn parse_custom_status(props: &Value, path: &str) -> Option<Value> {
    let props = props
        .as_object()
        .unwrap_or_else(|| panic!("{path}: props must be an object"));
    let raw = props.get("customStatus")?;
    let raw = raw
        .as_str()
        .unwrap_or_else(|| panic!("{path}: customStatus must be a JSON string"));
    let parsed: Value =
        serde_json::from_str(raw).unwrap_or_else(|err| panic!("{path}: customStatus JSON: {err}"));
    assert_shape_exact(
        &fixture("mobile.json", "custom_status_response"),
        &parsed,
        path,
    );
    Some(parsed)
}
async fn custom_status_me_and_id(app: &TestApp, token: &str, mm_id: &str) -> Option<Value> {
    let me = get_json(app, "/api/v4/users/me", token).await;
    let by_id = get_json(app, &format!("/api/v4/users/{mm_id}"), token).await;
    let from_me = parse_custom_status(&me["props"], "GET /users/me props");
    let from_id = parse_custom_status(&by_id["props"], "GET /users/{id} props");
    assert_eq!(from_me, from_id, "customStatus matches across profiles");
    if from_me.is_none() {
        assert_eq!(me["props"], json!({}), "GET /users/me props cleared");
        assert_eq!(by_id["props"], json!({}), "GET /users/:id props cleared");
    }
    from_me
}
async fn send_custom(app: &TestApp, token: &str, mm_id: &str, body: &Value) -> reqwest::Response {
    app.api_client
        .put(format!(
            "{}/api/v4/users/{}/status/custom",
            app.address, mm_id
        ))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .expect("PUT /users/{id}/status/custom")
}
async fn set_custom(app: &TestApp, token: &str, mm_id: &str, body: Value) {
    let response = send_custom(app, token, mm_id, &body).await;
    assert_eq!(StatusCode::OK, response.status());
    let response_body: Value = response.json().await.expect("custom status JSON");
    let ok_fixture = fixture("mobile.json", "custom_status_ok_response");
    assert_shape_exact(&ok_fixture, &response_body, "custom_status_ok_response");
    assert_eq!(response_body, json!({"status": "OK"}));
}
async fn reject_custom(app: &TestApp, token: &str, mm_id: &str, body: Value) {
    let response = send_custom(app, token, mm_id, &body).await;
    assert_eq!(StatusCode::BAD_REQUEST, response.status());
}
async fn set_and_fetch(app: &TestApp, token: &str, mm_id: &str, body: Value) -> Value {
    set_custom(app, token, mm_id, body).await;
    custom_status_me_and_id(app, token, mm_id)
        .await
        .expect("custom status visible on profiles")
}
fn assert_custom_no_expiry(status: &Value, emoji: &str, text: &str) {
    assert_eq!(status["emoji"], emoji);
    assert_eq!(status["text"], text);
    assert_eq!(status["duration"], "");
    assert_eq!(status["expires_at"], "0001-01-01T00:00:00Z");
}
async fn fetch_recent(app: &TestApp, token: &str, mm_id: &str) -> Vec<Value> {
    let body = get_json(
        app,
        &format!("/api/v4/users/{mm_id}/status/custom/recent"),
        token,
    )
    .await;
    let recent_fixture = fixture("mobile.json", "custom_status_response");
    let items = body.as_array().expect("recent custom statuses array");
    for item in items {
        assert_shape_exact(&recent_fixture, item, "recent_custom_status");
        let expires = item["expires_at"]
            .as_str()
            .expect("recent custom status expires_at string");
        DateTime::parse_from_rfc3339(expires).expect("recent custom status expiry is RFC3339");
    }
    items.clone()
}
#[tokio::test]
async fn j10_preferences_theme_and_notification_prefs_persist() {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, "J10 Preferences Org").await;
    let user = register_user(&app, org_id, "j10prefs").await;
    let token = login_v4(&app, &user).await;
    let prefs_path = "/api/v4/users/me/preferences";
    let user_prefs_path = format!("/api/v4/users/{}/preferences", user.mm_id);
    let update_body = filled(
        fixture("mobile.json", "preference_update_request"),
        &[("__USER_ID__", &user.mm_id)],
    );
    let update = app
        .api_client
        .put(format!("{}{}", app.address, user_prefs_path))
        .bearer_auth(&token)
        .json(&update_body)
        .send()
        .await
        .expect("update preferences");
    assert_eq!(StatusCode::OK, update.status());
    let update_response: Value = update.json().await.expect("preference update JSON");
    assert_shape_exact(
        &fixture("mobile.json", "preferences_status_response"),
        &update_response,
        "preferences_status_response",
    );
    assert_eq!(update_response["status"], "OK");
    let prefs = get_json(&app, prefs_path, &token).await;
    for item in prefs.as_array().expect("preferences array") {
        assert_shape_exact(
            &fixture("mobile.json", "preference_response"),
            item,
            "preference_response",
        );
        assert_eq!(item["user_id"], user.mm_id);
    }
    assert_pref(
        &app,
        prefs_path,
        &token,
        "theme",
        "",
        "{\"type\":\"light\"}",
    )
    .await;
    assert_pref(&app, prefs_path, &token, "notifications", "push", "all").await;
    assert_pref(
        &app,
        &user_prefs_path,
        &token,
        "theme",
        "",
        "{\"type\":\"light\"}",
    )
    .await;
    let theme_path = format!("{}/theme", user_prefs_path);
    let theme_by_category = get_json(&app, &theme_path, &token).await;
    let theme_item = theme_by_category
        .as_array()
        .expect("category array")
        .iter()
        .find(|item| item["category"] == "theme" && item["name"] == "")
        .expect("theme category item");
    assert_shape_exact(
        &fixture("mobile.json", "preference_response"),
        theme_item,
        "theme_preference_response",
    );
    let by_name_path = format!("{}/notifications/name/push", user_prefs_path);
    let by_name_body = get_json(&app, &by_name_path, &token).await;
    assert_shape_exact(
        &fixture("mobile.json", "preference_response"),
        &by_name_body,
        "preference_by_name_response",
    );
    assert_eq!(by_name_body["value"], "all");
    let dark_pref = json!([{
        "user_id": user.mm_id,
        "category": "theme",
        "name": "",
        "value": "{\"type\":\"dark\"}"
    }]);
    let dark_update = app
        .api_client
        .put(format!("{}{}", app.address, user_prefs_path))
        .bearer_auth(&token)
        .json(&dark_pref)
        .send()
        .await
        .expect("update dark theme");
    assert_eq!(StatusCode::OK, dark_update.status());
    assert_pref(
        &app,
        &theme_path,
        &token,
        "theme",
        "",
        "{\"type\":\"dark\"}",
    )
    .await;
    let fresh_token = login_v4(&app, &user).await;
    assert_pref(
        &app,
        prefs_path,
        &fresh_token,
        "theme",
        "",
        "{\"type\":\"dark\"}",
    )
    .await;
    let delete_pref = json!([{
        "user_id": user.mm_id,
        "category": "notifications",
        "name": "push",
        "value": "all"
    }]);
    let deleted = app
        .api_client
        .post(format!("{}{}/delete", app.address, user_prefs_path))
        .bearer_auth(&token)
        .json(&delete_pref)
        .send()
        .await
        .expect("delete preference");
    assert_eq!(StatusCode::OK, deleted.status());
    let after_delete: Value = deleted.json().await.expect("delete JSON");
    assert_shape_exact(
        &fixture("mobile.json", "preferences_status_response"),
        &after_delete,
        "delete_preferences_response",
    );
    let prefs = get_json(&app, prefs_path, &token).await;
    assert!(find_pref(&prefs, "notifications", "push").is_none());
}
#[tokio::test]
async fn j10_custom_status_expiry_and_clear() {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, "J10 Custom Status Org").await;
    let user = register_user(&app, org_id, "j10status").await;
    let token = login_v4(&app, &user).await;
    let row_id = user.mm_id.as_str();
    let tok = token.as_str();
    let status_fixture = fixture("mobile.json", "status_response");
    let update_fixture = fixture("mobile.json", "status_update_response");
    assert!(
        custom_status_me_and_id(&app, tok, row_id).await.is_none(),
        "new users have no custom status"
    );
    let presence_request = filled(
        fixture("mobile.json", "status_update_request"),
        &[("__USER_ID__", &user.mm_id)],
    );
    let presence = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/status",
            app.address, user.mm_id
        ))
        .bearer_auth(tok)
        .json(&presence_request)
        .send()
        .await
        .expect("set away presence");
    assert_eq!(StatusCode::OK, presence.status());
    let presence_body: Value = presence.json().await.expect("presence JSON");
    assert_status_payload(&update_fixture, &presence_body, "status_update_response");
    assert_eq!(presence_body["user_id"], user.mm_id);
    assert_eq!(presence_body["status"], "away");
    assert_eq!(presence_body["manual"], true);
    assert_eq!(presence_body["dnd_end_time"], 0);
    let read_status = get_json(&app, "/api/v4/users/me/status", tok).await;
    assert_status_payload(&status_fixture, &read_status, "status_response");
    assert_eq!(read_status["status"], "away");
    assert_eq!(read_status["dnd_end_time"], 0);
    let future_expires_at =
        DateTime::<Utc>::from_timestamp(Utc::now().timestamp() + 7200, 0).expect("future expiry");
    let future_raw = future_expires_at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let past_raw = DateTime::<Utc>::from_timestamp(Utc::now().timestamp() - 60, 0)
        .expect("past expiry")
        .to_rfc3339_opts(SecondsFormat::Secs, true);
    for invalid in [
        json!({"emoji": "", "text": "", "duration": ""}),
        json!({"emoji": ":x:", "text": "bad", "duration": "forever"}),
        json!({"emoji": ":x:", "text": "bad", "duration": "date_and_time"}),
        json!({"emoji": ":x:", "text": "bad", "duration": "one_hour"}),
        json!({"emoji": ":x:", "text": "bad", "duration": "thirty_minutes"}),
        json!({"emoji": ":x:", "text": "bad", "duration": "four_hours"}),
        json!({"emoji": ":x:", "text": "bad", "duration": "today"}),
        json!({"emoji": ":x:", "text": "bad", "duration": "this_week"}),
        json!({"emoji": ":x:", "text": "bad", "duration": "date_and_time", "expires_at": past_raw}),
        json!({"emoji": ":x:", "text": "bad", "duration": "", "expires_at": past_raw}),
        json!({"emoji": ":x:", "text": "bad", "duration": "", "expires_at": "not-a-timestamp"}),
    ] {
        reject_custom(&app, tok, row_id, invalid).await;
    }
    let custom_request = filled(
        fixture("mobile.json", "custom_status_request"),
        &[("__EXPIRES_AT__", &future_raw)],
    );
    let status = set_and_fetch(&app, tok, row_id, custom_request).await;
    assert_eq!(status["emoji"], ":coffee:");
    assert_eq!(status["text"], "Focus mode");
    assert_eq!(status["duration"], "date_and_time");
    let actual_expiry = DateTime::parse_from_rfc3339(
        status["expires_at"]
            .as_str()
            .expect("customStatus expires_at"),
    )
    .expect("customStatus expires_at is RFC3339")
    .with_timezone(&Utc);
    assert!(
        (actual_expiry.timestamp_millis() - future_expires_at.timestamp_millis()).abs() <= 5,
        "customStatus expiry matches the supplied RFC3339 timestamp"
    );
    assert!(
        actual_expiry > Utc::now(),
        "customStatus expiry is in future"
    );
    let recent = fetch_recent(&app, tok, row_id).await;
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0]["emoji"], ":coffee:");
    assert_eq!(recent[0]["text"], "Focus mode");
    assert_eq!(recent[0]["duration"], "date_and_time");
    let recent_expiry =
        DateTime::parse_from_rfc3339(recent[0]["expires_at"].as_str().expect("recent expires_at"))
            .expect("recent custom status expiry is RFC3339")
            .with_timezone(&Utc);
    assert!(
        (recent_expiry.timestamp_millis() - future_expires_at.timestamp_millis()).abs() <= 5,
        "recent custom status keeps the supplied expiry"
    );
    let status = set_and_fetch(
        &app,
        tok,
        row_id,
        json!({"emoji": ":wave:", "text": "Back soon", "duration": ""}),
    )
    .await;
    assert_custom_no_expiry(&status, ":wave:", "Back soon");
    let status = set_and_fetch(
        &app,
        tok,
        row_id,
        json!({"emoji": ":clock:", "text": "Canonical", "duration": "", "expires_at": future_raw.clone()}),
    )
    .await;
    assert!(status["emoji"] == ":clock:" && status["text"] == "Canonical");
    assert_eq!(status["duration"], "date_and_time");
    let canonical_expiry =
        DateTime::parse_from_rfc3339(status["expires_at"].as_str().expect("canonical expires_at"))
            .expect("canonical custom status expiry is RFC3339")
            .with_timezone(&Utc);
    assert!(
        (canonical_expiry.timestamp_millis() - future_expires_at.timestamp_millis()).abs() <= 5,
        "empty duration with future expiry canonicalizes to date_and_time"
    );
    let status = set_and_fetch(
        &app,
        tok,
        row_id,
        json!({"emoji": "", "text": "Text only", "duration": ""}),
    )
    .await;
    assert_custom_no_expiry(&status, "", "Text only");
    assert_ne!(status["emoji"], "speech_balloon");
    let long_text = "é".repeat(120);
    let status = set_and_fetch(
        &app,
        tok,
        row_id,
        json!({"emoji": ":abc:", "text": long_text, "duration": ""}),
    )
    .await;
    assert_eq!(status["text"].as_str().expect("text").chars().count(), 100);
    assert_eq!(status["text"], "é".repeat(100));
    assert_eq!(status["emoji"], ":abc:");
    assert_eq!(status["duration"], "");
    assert_eq!(status["expires_at"], "0001-01-01T00:00:00Z");
    set_and_fetch(
        &app,
        tok,
        row_id,
        json!({"emoji": ":one:", "text": "Dedupe", "duration": ""}),
    )
    .await;
    set_and_fetch(
        &app,
        tok,
        row_id,
        json!({"emoji": ":two:", "text": "Dedupe", "duration": ""}),
    )
    .await;
    let recent = fetch_recent(&app, tok, row_id).await;
    let deduped: Vec<&Value> = recent
        .iter()
        .filter(|item| item["text"] == "Dedupe")
        .collect();
    assert_eq!(deduped.len(), 1, "recent dedupes by equal text");
    assert_eq!(deduped[0]["emoji"], ":two:");
    assert_eq!(recent[0]["text"], "Dedupe");
    for index in 1..=6 {
        set_and_fetch(
            &app,
            tok,
            row_id,
            json!({"emoji": ":hash:", "text": format!("Recent {index}"), "duration": ""}),
        )
        .await;
    }
    let recent = fetch_recent(&app, tok, row_id).await;
    assert_eq!(recent.len(), 5, "recent custom statuses are capped at 5");
    let texts: Vec<&str> = recent
        .iter()
        .map(|item| item["text"].as_str().expect("recent text"))
        .collect();
    assert_eq!(
        texts,
        vec!["Recent 6", "Recent 5", "Recent 4", "Recent 3", "Recent 2"]
    );
    let clear = app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/status/custom",
            app.address, user.mm_id
        ))
        .bearer_auth(tok)
        .send()
        .await
        .expect("clear custom status");
    assert_eq!(StatusCode::OK, clear.status());
    let clear_body: Value = clear.json().await.expect("clear JSON");
    assert_shape_exact(
        &fixture("mobile.json", "custom_status_ok_response"),
        &clear_body,
        "clear_custom_status_response",
    );
    assert!(
        custom_status_me_and_id(&app, tok, row_id).await.is_none(),
        "DELETE clears customStatus from both profiles"
    );
    let active = set_and_fetch(
        &app,
        tok,
        row_id,
        json!({"emoji": ":tea:", "text": "Expiring", "duration": "date_and_time", "expires_at": future_raw}),
    )
    .await;
    assert_eq!(active["text"], "Expiring");
    sqlx::query("UPDATE users SET status_expires_at = NOW() - INTERVAL '1 minute' WHERE id = $1")
        .bind(user.id)
        .execute(&app.db_pool)
        .await
        .expect("move custom status expiry into the past");
    assert!(
        custom_status_me_and_id(&app, tok, row_id).await.is_none(),
        "expired customStatus is omitted and props is cleared"
    );
}
