//! J2 channel browsing and unread state, including public/private/DM/GM
//! listings, unread/mention counts, status ids, and channel view.

use reqwest::StatusCode;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};

use crate::harness::{
    add_channel_member, add_team_member, assert_no_extra_top_level_keys, assert_shape,
    create_channel, create_dm, create_group_dm, create_org, create_post, create_team, filled,
    fixture, login_v4, register_user, TestApp,
};

fn channel_by_id<'a>(channels: &'a Value, id: &str) -> &'a Value {
    channels
        .as_array()
        .expect("channels array")
        .iter()
        .find(|item| item["id"] == id)
        .unwrap_or_else(|| panic!("channel {id} missing from {channels}"))
}

async fn fetch_array(app: &TestApp, path: &str, token: &str) -> Value {
    let response = app
        .api_client
        .get(format!("{}{}", app.address, path))
        .bearer_auth(token)
        .send()
        .await
        .unwrap_or_else(|err| panic!("GET {path}: {err}"));
    assert_eq!(StatusCode::OK, response.status(), "GET {path}");
    response.json().await.expect("array JSON")
}

async fn fetch_json(app: &TestApp, path: &str, token: &str) -> Value {
    let response = app
        .api_client
        .get(format!("{}{}", app.address, path))
        .bearer_auth(token)
        .send()
        .await
        .unwrap_or_else(|err| panic!("GET {path}: {err}"));
    assert_eq!(StatusCode::OK, response.status(), "GET {path}");
    response.json().await.expect("object JSON")
}

fn assert_status_payload(fixture_status: &Value, body: &Value, path: &str) {
    assert_shape(fixture_status, body, path);
    assert_no_extra_top_level_keys(fixture_status, body, path);
    let object = body.as_object().expect("status object");
    for field in ["text", "emoji", "expires_at"] {
        assert!(
            !object.contains_key(field),
            "{path}: status object must not include {field}"
        );
    }
}

fn custom_status_props(user: &Value, path: &str) -> Value {
    let props = user["props"].as_object().expect("props is an object");
    let raw = props
        .get("customStatus")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{path}: props.customStatus is a JSON string"));
    let parsed: Value =
        serde_json::from_str(raw).unwrap_or_else(|err| panic!("{path}: customStatus JSON: {err}"));
    let custom_fixture = fixture("mobile.json", "custom_status_response");
    assert_shape(&custom_fixture, &parsed, path);
    assert_no_extra_top_level_keys(&custom_fixture, &parsed, path);
    parsed
}

#[tokio::test]
async fn j2_browse_team_and_public_private_dm_gm_channels() {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, "J2 Channels Org").await;
    let a = register_user(&app, org_id, "j2alpha").await;
    let b = register_user(&app, org_id, "j2bravo").await;
    let c = register_user(&app, org_id, "j2charlie").await;
    let team_id = create_team(&app, org_id, &a).await;
    add_team_member(&app, team_id, &b).await;
    add_team_member(&app, team_id, &c).await;
    let token_a = login_v4(&app, &a).await;
    let token_c = login_v4(&app, &c).await;

    let public = create_channel(&app, &token_a, team_id, "j2public", "J2 Public", "O").await;
    add_channel_member(&app, &token_a, &public, &b).await;
    let private = create_channel(&app, &token_a, team_id, "j2private", "J2 Private", "P").await;
    add_channel_member(&app, &token_a, &private, &b).await;
    let dm = create_dm(&app, &token_a, &a, &b).await;
    let gm = create_group_dm(&app, &token_a, &a, &b, &c).await;

    let team_mm = encode_mm_id(team_id);
    let teams = fetch_array(&app, "/api/v4/users/me/teams", &token_a).await;
    let team = teams
        .as_array()
        .expect("teams array")
        .iter()
        .find(|item| item["id"] == team_mm)
        .expect("team listed");
    assert_shape(
        &fixture("mobile.json", "team_response"),
        team,
        "team_response",
    );

    for path in [
        format!("/api/v4/users/me/teams/{team_mm}/channels"),
        "/api/v4/users/me/channels".to_string(),
        format!("/api/v4/teams/{team_mm}/channels"),
        format!("/api/v4/users/{}/teams/{team_mm}/channels", a.mm_id),
    ] {
        let channels = fetch_array(&app, &path, &token_a).await;
        for expected in [(&public, "O"), (&private, "P"), (&dm, "D"), (&gm, "G")] {
            let channel = channel_by_id(&channels, &expected.0.mm_id);
            assert_shape(
                &fixture("mobile.json", "channel_response"),
                channel,
                "channel_response",
            );
            assert_eq!(channel["type"], expected.1, "channel type for {path}");
            let expected_team = if matches!(expected.1, "D" | "G") {
                ""
            } else {
                team_mm.as_str()
            };
            assert_eq!(channel["team_id"], expected_team, "team_id for {path}");
        }
    }

    let c_channels = fetch_array(
        &app,
        &format!("/api/v4/users/me/teams/{team_mm}/channels"),
        &token_c,
    )
    .await;
    let c_ids: Vec<&str> = c_channels
        .as_array()
        .expect("C channels array")
        .iter()
        .map(|item| item["id"].as_str().expect("id"))
        .collect();
    assert!(c_ids.contains(&gm.mm_id.as_str()), "GM is visible to C");
    assert!(
        !c_ids.contains(&public.mm_id.as_str())
            && !c_ids.contains(&private.mm_id.as_str())
            && !c_ids.contains(&dm.mm_id.as_str()),
        "membership-scoped listings must hide C's non-member channels"
    );
}

#[tokio::test]
async fn j2_unread_mentions_status_ids_and_channel_view() {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, "J2 Unread Org").await;
    let a = register_user(&app, org_id, "j2reader").await;
    let b = register_user(&app, org_id, "j2writer").await;
    let team_id = create_team(&app, org_id, &a).await;
    add_team_member(&app, team_id, &b).await;
    let token_a = login_v4(&app, &a).await;
    let token_b = login_v4(&app, &b).await;
    let channel = create_channel(&app, &token_a, team_id, "j2unread", "J2 Unread", "O").await;
    add_channel_member(&app, &token_a, &channel, &b).await;

    create_post(&app, &token_b, &channel, "hello team").await;
    create_post(
        &app,
        &token_b,
        &channel,
        &format!("ping @{} please", a.username),
    )
    .await;

    let unread = app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}/unread",
            app.address, channel.mm_id
        ))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("channel unread");
    assert_eq!(StatusCode::OK, unread.status());
    let unread_body: Value = unread.json().await.expect("channel unread JSON");
    assert_shape(
        &fixture("mobile.json", "unread_response"),
        &unread_body,
        "unread_response",
    );
    assert_eq!(unread_body["team_id"], encode_mm_id(team_id));
    assert_eq!(unread_body["channel_id"], channel.mm_id);
    assert_eq!(unread_body["msg_count"], 2);
    assert_eq!(unread_body["mention_count"], 1);
    assert_eq!(unread_body["mention_count_root"], 1);
    assert_eq!(unread_body["msg_count_root"], 2);

    let team_unreads = fetch_array(&app, "/api/v4/users/me/teams/unread", &token_a).await;
    let team_unread = team_unreads
        .as_array()
        .expect("team unread array")
        .iter()
        .find(|item| item["team_id"] == encode_mm_id(team_id))
        .expect("team unread entry");
    assert_shape(
        &fixture("mobile.json", "team_unread_response"),
        team_unread,
        "team_unread_response",
    );
    assert_eq!(team_unread["mention_count"], 1);
    assert_eq!(team_unread["mention_count_root"], 1);

    let single_team_unread = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/unread",
            app.address,
            a.mm_id,
            encode_mm_id(team_id)
        ))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("single team unread");
    assert_eq!(StatusCode::OK, single_team_unread.status());
    let single_body: Value = single_team_unread.json().await.expect("team unread JSON");
    assert_shape(
        &fixture("mobile.json", "team_unread_response"),
        &single_body,
        "single_team_unread_response",
    );
    assert_eq!(single_body["mention_count"], 1);
    assert_eq!(single_body["mention_count_root"], 1);

    let read = app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/members/{}/read",
            app.address, channel.mm_id, a.mm_id
        ))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("mark read");
    assert_eq!(StatusCode::OK, read.status());
    let read_body: Value = read.json().await.expect("mark read JSON");
    assert_eq!(read_body["status"], "OK");

    let unread_zero: Value = app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}/unread",
            app.address, channel.mm_id
        ))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("unread after read")
        .json()
        .await
        .expect("unread JSON");
    assert_eq!(unread_zero["msg_count"], 0);
    assert_eq!(unread_zero["mention_count"], 0);

    create_post(&app, &token_b, &channel, "new message after read").await;
    let unread_one: Value = app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}/unread",
            app.address, channel.mm_id
        ))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("unread after new post")
        .json()
        .await
        .expect("unread JSON");
    assert_eq!(unread_one["msg_count"], 1);

    let view_body_in = filled(
        fixture("mobile.json", "view_channel_request"),
        &[("__CHANNEL_ID__", &channel.mm_id)],
    );
    let view = app
        .api_client
        .post(format!("{}/api/v4/channels/members/me/view", app.address))
        .bearer_auth(&token_a)
        .json(&view_body_in)
        .send()
        .await
        .expect("view channel");
    assert_eq!(StatusCode::OK, view.status());
    let view_body: Value = view.json().await.expect("view JSON");
    assert_shape(
        &fixture("mobile.json", "view_channel_response"),
        &view_body,
        "view_channel_response",
    );
    assert!(
        view_body["last_viewed_at_times"][&channel.mm_id].is_number(),
        "view response includes the viewed channel timestamp"
    );

    let unread_after_view: Value = app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}/unread",
            app.address, channel.mm_id
        ))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("unread after view")
        .json()
        .await
        .expect("unread JSON");
    assert_eq!(unread_after_view["msg_count"], 0);

    let presence_request = filled(
        fixture("mobile.json", "status_update_request"),
        &[("__USER_ID__", &a.mm_id)],
    );
    let set_presence = app
        .api_client
        .put(format!("{}/api/v4/users/{}/status", app.address, a.mm_id))
        .bearer_auth(&token_a)
        .json(&presence_request)
        .send()
        .await
        .expect("update presence");
    assert_eq!(StatusCode::OK, set_presence.status());
    let status_update_fixture = fixture("mobile.json", "status_update_response");
    let status_fixture = fixture("mobile.json", "status_response");
    let set_presence_body: Value = set_presence.json().await.expect("status JSON");
    assert_status_payload(
        &status_update_fixture,
        &set_presence_body,
        "status_update_response",
    );
    assert_eq!(set_presence_body["user_id"], a.mm_id);
    assert_eq!(set_presence_body["status"], "away");
    assert_eq!(set_presence_body["dnd_end_time"], 0);

    let custom_status = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/status/custom",
            app.address, a.mm_id
        ))
        .bearer_auth(&token_a)
        .json(&json!({"emoji": ":phone:", "text": "On call", "duration": ""}))
        .send()
        .await
        .expect("update custom status");
    assert_eq!(StatusCode::OK, custom_status.status());
    let custom_status_body: Value = custom_status.json().await.expect("custom status JSON");
    let custom_ok_fixture = fixture("mobile.json", "custom_status_ok_response");
    assert_shape(
        &custom_ok_fixture,
        &custom_status_body,
        "custom_status_ok_response",
    );
    assert_no_extra_top_level_keys(
        &custom_ok_fixture,
        &custom_status_body,
        "custom_status_ok_response",
    );
    assert_eq!(custom_status_body, json!({"status": "OK"}));

    // Custom status is exposed on user profiles via props.customStatus.
    let me_body = fetch_json(&app, "/api/v4/users/me", &token_a).await;
    let me_custom = custom_status_props(&me_body, "GET /users/me");
    assert_eq!(me_custom["emoji"], ":phone:");
    assert_eq!(me_custom["text"], "On call");
    assert_eq!(me_custom["duration"], "");
    assert_eq!(me_custom["expires_at"], "0001-01-01T00:00:00Z");
    let by_id_body = fetch_json(&app, &format!("/api/v4/users/{}", a.mm_id), &token_a).await;
    let by_id_custom = custom_status_props(&by_id_body, "GET /users/{id}");
    assert_eq!(me_custom, by_id_custom, "customStatus on both profiles");

    let my_status = app
        .api_client
        .get(format!("{}/api/v4/users/me/status", app.address))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("my status");
    assert_eq!(StatusCode::OK, my_status.status());
    let my_status_body: Value = my_status.json().await.expect("my status JSON");
    let user_status = app
        .api_client
        .get(format!("{}/api/v4/users/{}/status", app.address, a.mm_id))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("user status");
    assert_eq!(StatusCode::OK, user_status.status());
    let user_status_body: Value = user_status.json().await.expect("user status JSON");
    for (label, body) in [
        ("status_response", &my_status_body),
        ("user_status_response", &user_status_body),
    ] {
        assert_status_payload(&status_fixture, body, label);
        assert_eq!(body["user_id"], a.mm_id);
        assert_eq!(body["status"], "away");
        assert_eq!(body["manual"], true);
        assert_eq!(body["dnd_end_time"], 0);
        assert!(body["last_activity_at"].as_i64().unwrap_or(0) > 0);
    }

    let status_ids_request = filled(
        fixture("mobile.json", "status_ids_request"),
        &[("__USER_A__", &a.mm_id), ("__USER_B__", &b.mm_id)],
    );
    let statuses = app
        .api_client
        .post(format!("{}/api/v4/users/status/ids", app.address))
        .bearer_auth(&token_a)
        .json(&status_ids_request)
        .send()
        .await
        .expect("status ids");
    assert_eq!(StatusCode::OK, statuses.status());
    let statuses_body: Value = statuses.json().await.expect("status ids JSON");
    let items = statuses_body.as_array().expect("statuses array");
    assert_eq!(items.len(), 2);
    for item in items {
        assert_status_payload(&status_fixture, item, "status_response");
        assert_eq!(item["dnd_end_time"], 0);
    }
    let a_status = items
        .iter()
        .find(|item| item["user_id"] == a.mm_id)
        .expect("A status present");
    assert_eq!(a_status["status"], "away");
    assert_eq!(a_status["manual"], true);
    assert!(a_status["last_activity_at"].as_i64().unwrap_or(0) > 0);
    let b_status = items
        .iter()
        .find(|item| item["user_id"] == b.mm_id)
        .expect("B status present");
    assert!(
        ["online", "away", "dnd", "offline"]
            .contains(&b_status["status"].as_str().expect("B status string")),
        "B status is a valid Mattermost presence value"
    );
    assert!(b_status["last_activity_at"].as_i64().unwrap_or(0) > 0);
}
