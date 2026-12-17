//! J7 notifications: device registration/unregistration, push and email
//! preferences, and proof the journey does not depend on `POST /notifications/ack` (AC4).

use reqwest::{header::CONTENT_TYPE, Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{
    assert_no_extra_top_level_keys, assert_shape, create_dm, create_post, filled, fixture,
    ChannelRef, TestApp,
};
use crate::support::{
    delete_json_with_body, get_json, http_json, put_json, setup_journey, Journey,
};

const CAPABILITIES_JSON: &str = include_str!("../../compat/capabilities.json");

fn expect_status(status: StatusCode, expected: StatusCode, body: &Value, context: &str) {
    assert_eq!(expected, status, "{context}: {body}");
}

fn assert_status_ok(body: &Value, context: &str) {
    let expected = fixture("notifications.json", "status_ok_response");
    assert_shape(&expected, body, context);
    assert_no_extra_top_level_keys(&expected, body, context);
    assert_eq!(body, &json!({"status": "OK"}), "{context}");
}

fn find_pref<'a>(prefs: &'a Value, category: &str, name: &str) -> Option<&'a Value> {
    prefs
        .as_array()?
        .iter()
        .find(|item| item["category"] == category && item["name"] == name)
}

async fn email_workflows(app: &TestApp, user_id: Uuid) -> Vec<Option<String>> {
    sqlx::query_scalar(
        "SELECT workflow_key FROM email_outbox \
         WHERE recipient_user_id = $1 ORDER BY created_at ASC, workflow_key ASC",
    )
    .bind(user_id)
    .fetch_all(&app.db_pool)
    .await
    .expect("read email_outbox rows")
}

async fn device_rows(
    app: &TestApp,
    user_id: Uuid,
) -> Vec<(String, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT device_id, token, platform FROM user_devices \
         WHERE user_id = $1 ORDER BY device_id",
    )
    .bind(user_id)
    .fetch_all(&app.db_pool)
    .await
    .expect("read user_devices rows")
}

async fn attach_or_update(
    journey: &Journey,
    method: Method,
    device_id: &str,
    token: &str,
    platform: &str,
    context: &str,
) {
    let body = filled(
        fixture("notifications.json", "device_request"),
        &[
            ("__DEVICE_ID__", device_id),
            ("__TOKEN__", token),
            ("__PLATFORM__", platform),
        ],
    );
    let (status, response) = http_json(
        &journey.app,
        &journey.token_a,
        method,
        "/api/v4/users/sessions/device",
        Some(&body),
    )
    .await;
    expect_status(status, StatusCode::OK, &response, context);
    assert_status_ok(&response, context);
}

async fn put_push_preference(journey: &Journey, value: &str) -> Value {
    let path = format!("/api/v4/users/{}/preferences", journey.user_a.mm_id);
    let body = filled(
        fixture("notifications.json", "push_preference_update"),
        &[("__USER_ID__", &journey.user_a.mm_id), ("__VALUE__", value)],
    );
    let context = format!("PUT {path} push={value}");
    let (status, response) = put_json(&journey.app, &journey.token_a, &path, &body).await;
    expect_status(status, StatusCode::OK, &response, &context);
    assert_status_ok(&response, &context);

    let (status, prefs) = get_json(&journey.app, &journey.token_a, &path).await;
    expect_status(status, StatusCode::OK, &prefs, &context);
    let pref_shape = fixture("notifications.json", "preference_response");
    for (index, pref) in prefs
        .as_array()
        .unwrap_or_else(|| panic!("{context}: preferences array: {prefs}"))
        .iter()
        .enumerate()
    {
        assert_shape(
            &pref_shape,
            pref,
            &format!("{context}.preferences[{index}]"),
        );
        assert_eq!(pref["user_id"], journey.user_a.mm_id, "{context}: user_id");
    }
    let item = find_pref(&prefs, "notifications", "push")
        .unwrap_or_else(|| panic!("{context}: notifications/push preference missing"));
    assert_eq!(item["category"], "notifications", "{context}: category");
    assert_eq!(item["name"], "push", "{context}: name");
    assert_eq!(item["value"], value, "{context}: persisted value");
    item.clone()
}

async fn assert_pref_value(journey: &Journey, category: &str, name: &str, value: &str) {
    let path = format!("/api/v4/users/{}/preferences", journey.user_a.mm_id);
    let (status, prefs) = get_json(&journey.app, &journey.token_a, &path).await;
    expect_status(status, StatusCode::OK, &prefs, "GET preferences");
    let item = find_pref(&prefs, category, name)
        .unwrap_or_else(|| panic!("preference {category}/{name} missing"));
    assert_eq!(item["value"], value);
}

async fn journey_dm(journey: &Journey) -> ChannelRef {
    create_dm(
        &journey.app,
        &journey.token_a,
        &journey.user_a,
        &journey.user_b,
    )
    .await
}

#[tokio::test]
async fn j7_device_registration_unregistration_and_push_preferences() {
    let journey = setup_journey("J7 Notifications").await;
    let user_id = journey.user_a.id;

    // POST trims device_id, derives platform from the prefix, and falls back to
    // the trimmed request token when the embedded suffix is empty.
    attach_or_update(
        &journey,
        Method::POST,
        "  ios_rn-v2:  ",
        "  fallback-token-one  ",
        "ignored-platform",
        "POST device ios",
    )
    .await;
    assert_eq!(
        device_rows(&journey.app, user_id).await,
        vec![(
            "ios_rn-v2:".to_string(),
            Some("fallback-token-one".to_string()),
            Some("ios".to_string())
        )],
        "trimmed device id, derived ios platform, and request token fallback"
    );

    // PUT updates the same row; request platform is ignored, `ios` stays derived.
    attach_or_update(
        &journey,
        Method::PUT,
        "  ios_rn-v2:  ",
        "  fallback-token-two  ",
        "android",
        "PUT device ios",
    )
    .await;
    assert_eq!(
        device_rows(&journey.app, user_id).await,
        vec![(
            "ios_rn-v2:".to_string(),
            Some("fallback-token-two".to_string()),
            Some("ios".to_string())
        )],
        "PUT updates token in place and continues deriving platform from device_id"
    );

    // Embedded colon tokens win over the request token; android is trimmed too.
    attach_or_update(
        &journey,
        Method::POST,
        "  android_rn-v2:embedded-android-token  ",
        "request-token-ignored",
        "ios",
        "POST device android",
    )
    .await;
    assert_eq!(
        device_rows(&journey.app, user_id).await,
        vec![
            (
                "android_rn-v2:embedded-android-token".to_string(),
                Some("embedded-android-token".to_string()),
                Some("android".to_string())
            ),
            (
                "ios_rn-v2:".to_string(),
                Some("fallback-token-two".to_string()),
                Some("ios".to_string())
            )
        ],
        "embedded token and android platform derivation"
    );

    // Push preference values required by the light client: all, mention, none.
    for value in ["all", "mention", "none"] {
        put_push_preference(&journey, value).await;
    }

    // Email preference: RustChat honours `users.notify_props.email` (combined
    // with `user_preferences.notify_email`; most restrictive wins), persisted
    // via profile patch. `PUT /preferences` only writes `mattermost_preferences`.
    let patch_path = format!("/api/v4/users/{}/patch", journey.user_a.mm_id);
    let patch_body = fixture("notifications.json", "profile_notify_props_request");
    let (status, profile) = http_json(
        &journey.app,
        &journey.token_a,
        Method::PUT,
        &patch_path,
        Some(&patch_body),
    )
    .await;
    expect_status(
        status,
        StatusCode::OK,
        &profile,
        "profile notify_props patch",
    );
    let profile_shape = fixture("notifications.json", "profile_notify_props_response");
    assert_shape(&profile_shape, &profile, "profile notify_props patch");
    assert_eq!(profile["id"], journey.user_a.mm_id);
    let expected_notify_props = profile_shape["notify_props"].clone();
    assert_eq!(profile["notify_props"], expected_notify_props);
    let (status, me) = get_json(&journey.app, &journey.token_a, "/api/v4/users/me").await;
    expect_status(status, StatusCode::OK, &me, "GET /users/me");
    assert_eq!(me["notify_props"], expected_notify_props);

    // `PUT /preferences` persists the light-client `notifications/push` value in
    // `mattermost_preferences` (J10 route contract). Server-side push recipient
    // selection reads channel `notify_props.push`, then profile
    // `users.notify_props.push`, then `user_preferences.notify_push`; the
    // profile patch is exercised by the email delivery check below.
    // Backend->push-proxy payload/deep-link shapes are asserted end-to-end in
    // `j7_push_contract.rs`.
    //
    // The web email preference store defaults to `none`. Enable it so the
    // profile patch is the deciding control below.
    sqlx::query(
        "INSERT INTO user_preferences (user_id, notify_email) VALUES ($1, 'all') \
         ON CONFLICT (user_id) DO UPDATE SET notify_email = EXCLUDED.notify_email",
    )
    .bind(user_id)
    .execute(&journey.app.db_pool)
    .await
    .expect("enable web email preference");

    let dm = journey_dm(&journey).await;
    let dm_message = format!("j7 dm {}", Uuid::new_v4().simple());
    let dm_post = create_post(&journey.app, &journey.token_b, &dm, &dm_message).await;
    assert_eq!(dm_post["channel_id"], dm.mm_id);
    assert_eq!(dm_post["message"], dm_message.as_str());
    assert_eq!(
        email_workflows(&journey.app, user_id).await,
        vec![Some("offline_messages".to_string())],
        "enabled email preference enqueues a DM notification email"
    );

    // Profile email=false overrides the enabled web preference: the mention
    // still posts and triggers push, but no mention email is enqueued.
    let disable_body = fixture(
        "notifications.json",
        "profile_notify_props_disable_email_request",
    );
    let (status, disabled_profile) = http_json(
        &journey.app,
        &journey.token_a,
        Method::PUT,
        &patch_path,
        Some(&disable_body),
    )
    .await;
    expect_status(
        status,
        StatusCode::OK,
        &disabled_profile,
        "profile notify_props disable email",
    );
    let disabled_shape = fixture(
        "notifications.json",
        "profile_notify_props_disable_email_response",
    );
    assert_shape(
        &disabled_shape,
        &disabled_profile,
        "profile notify_props disable email",
    );
    assert_eq!(disabled_profile["id"], journey.user_a.mm_id);
    assert_eq!(
        disabled_profile["notify_props"],
        disabled_shape["notify_props"]
    );
    let (status, me) = get_json(&journey.app, &journey.token_a, "/api/v4/users/me").await;
    expect_status(
        status,
        StatusCode::OK,
        &me,
        "GET /users/me after email disable",
    );
    assert_eq!(me["notify_props"], disabled_shape["notify_props"]);

    let mention_message = format!(
        "j7 mention @{} {}",
        journey.user_a.username,
        Uuid::new_v4().simple()
    );
    let mention_post = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        &mention_message,
    )
    .await;
    assert_eq!(mention_post["channel_id"], journey.channel.mm_id);
    assert_eq!(mention_post["message"], mention_message.as_str());
    assert_eq!(
        email_workflows(&journey.app, user_id).await,
        vec![Some("offline_messages".to_string())],
        "profile email=false suppresses the mention notification email"
    );

    // DELETE with a JSON body removes only the named device and is idempotent.
    let detach_path = "/api/v4/users/sessions/device";
    let detach_body = filled(
        fixture("notifications.json", "device_delete_request"),
        &[("__DEVICE_ID__", "ios_rn-v2:")],
    );
    let (status, response) =
        delete_json_with_body(&journey.app, &journey.token_a, detach_path, &detach_body).await;
    expect_status(status, StatusCode::OK, &response, "DELETE device");
    assert_status_ok(&response, "DELETE device");
    assert_eq!(
        device_rows(&journey.app, user_id).await,
        vec![(
            "android_rn-v2:embedded-android-token".to_string(),
            Some("embedded-android-token".to_string()),
            Some("android".to_string())
        )],
        "DELETE removes only the named device"
    );
    let (status, response) =
        delete_json_with_body(&journey.app, &journey.token_a, detach_path, &detach_body).await;
    expect_status(status, StatusCode::OK, &response, "repeat DELETE device");
    assert_status_ok(&response, "repeat DELETE device");
    assert_eq!(
        device_rows(&journey.app, user_id).await.len(),
        1,
        "repeat DELETE is an idempotent success that leaves other devices intact"
    );
}

#[tokio::test]
async fn j7_notification_ack_is_not_required_for_push_journey() {
    // AC4 (docs/plans/production-safe-2026-12/contracts/mobile-light-client.md
    // J7 + manifest): `/notifications/ack` is unsupported (501) and unused by push.
    let manifest: Value =
        serde_json::from_str(CAPABILITIES_JSON).expect("capabilities manifest is valid JSON");
    let route = &manifest["route_overrides"]["POST /notifications/ack"];
    assert_eq!(route["status"], "unsupported", "manifest AC4 status");
    assert_eq!(route["enforced"], true, "manifest AC4 enforcement");
    assert_eq!(route["replaces"], "already returns 501");

    let journey = setup_journey("J7 AC4").await;

    // Complete journey without ack: device, preferences, DM + mention posts.
    attach_or_update(
        &journey,
        Method::POST,
        "  ios_rn-v2:ac4-token  ",
        "unused",
        "ios",
        "AC4 device registration",
    )
    .await;
    assert_eq!(
        device_rows(&journey.app, journey.user_a.id).await,
        vec![(
            "ios_rn-v2:ac4-token".to_string(),
            Some("ac4-token".to_string()),
            Some("ios".to_string())
        )],
        "AC4 device is registered without an ack"
    );
    put_push_preference(&journey, "all").await;
    let dm = journey_dm(&journey).await;
    let dm_post = create_post(
        &journey.app,
        &journey.token_b,
        &dm,
        &format!("j7 ac4 dm {}", Uuid::new_v4().simple()),
    )
    .await;
    assert_eq!(dm_post["channel_id"], dm.mm_id);
    let mention_message = format!(
        "j7 ac4 mention @{} {}",
        journey.user_a.username,
        Uuid::new_v4().simple()
    );
    let mention_post = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        &mention_message,
    )
    .await;
    assert_eq!(mention_post["message"], mention_message.as_str());

    // The ack endpoint still advertises the standard unsupported response.
    let ack_response = journey
        .app
        .api_client
        .post(format!("{}/api/v4/notifications/ack", journey.app.address))
        .bearer_auth(&journey.token_a)
        .json(&json!({"notification_id": Uuid::new_v4().simple().to_string()}))
        .send()
        .await
        .expect("POST /api/v4/notifications/ack");
    assert_eq!(ack_response.status(), StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        ack_response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json"),
        "standard 501 responses are JSON"
    );
    assert_eq!(
        ack_response
            .headers()
            .get("x-mm-compat")
            .and_then(|value| value.to_str().ok()),
        Some("unsupported"),
        "unsupported routes advertise x-mm-compat: unsupported"
    );
    let ack_body: Value = ack_response.json().await.expect("501 JSON body");
    let ack_fixture = fixture("notifications.json", "notification_ack_501");
    assert_shape(&ack_fixture, &ack_body, "notification_ack_501");
    assert_no_extra_top_level_keys(&ack_fixture, &ack_body, "notification_ack_501");
    assert_eq!(ack_body, ack_fixture);

    // Message delivery and push state continue to work after the 501: nothing
    // in the mobile journey waits for or requires acknowledgement.
    let follow_up = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        &format!("j7 ac4 follow-up {}", Uuid::new_v4().simple()),
    )
    .await;
    assert_eq!(follow_up["channel_id"], journey.channel.mm_id);
    assert_eq!(
        device_rows(&journey.app, journey.user_a.id).await.len(),
        1,
        "device registration is unaffected by the unsupported ack endpoint"
    );
    assert_pref_value(&journey, "notifications", "push", "all").await;
}
