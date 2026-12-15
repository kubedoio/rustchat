//! Regression coverage for issue #529: the v1 webhook **list** endpoints must
//! not disclose the webhook execution token to ordinary team members, while the
//! creator keeps access to the token from `create` and the owner/admin-gated
//! `GET /api/v1/hooks/{incoming,outgoing}/{id}`.
#![allow(clippy::needless_borrows_for_generic_args)]
use crate::common::{spawn_app, TestApp};
use rustchat::models::Team;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

const PASSWORD: &str = "Password123!";

struct WebhookFixture {
    team_id: Uuid,
    channel_id: Uuid,
    creator_token: String,
    member_token: String,
}

async fn register_user(app: &TestApp, username: &str, email: &str) {
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": PASSWORD,
            "display_name": username,
        }))
        .send()
        .await
        .expect("registration request should be sent");
    assert!(
        response.status().is_success(),
        "registration should succeed, got {}",
        response.status()
    );
}

/// Returns `(bearer token, user id)`.
async fn login_user(app: &TestApp, email: &str) -> (String, Uuid) {
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .json(&json!({
            "email": email,
            "password": PASSWORD,
        }))
        .send()
        .await
        .expect("login request should be sent");
    assert_eq!(
        200,
        response.status().as_u16(),
        "login for {email} should succeed"
    );
    let body: Value = response.json().await.expect("login body should be JSON");
    let token = body["token"]
        .as_str()
        .expect("login response should contain a token")
        .to_string();
    let user_id = body["user"]["id"]
        .as_str()
        .expect("login response should contain a user id");
    (
        token,
        Uuid::parse_str(user_id).expect("user id should be a UUID"),
    )
}

/// Creates a team owned by an `org_admin` creator, a channel in that team, and
/// a second plain member of the team (added through the v1 membership route).
async fn setup_team_with_member(app: &TestApp) -> WebhookFixture {
    register_user(app, "hookowner", "hookowner@example.com").await;

    // Team creation requires TEAM_MANAGE, which plain members do not have.
    sqlx::query("UPDATE users SET role = 'org_admin' WHERE username = 'hookowner'")
        .execute(&app.db_pool)
        .await
        .expect("failed to promote webhook owner to org_admin");

    let (creator_token, _creator_id) = login_user(app, "hookowner@example.com").await;

    let team_response = app
        .api_client
        .post(format!("{}/api/v1/teams", app.address))
        .header("Authorization", format!("Bearer {}", creator_token))
        .json(&json!({
            "name": "webhook-team",
            "display_name": "Webhook Team",
            "description": "Team for webhook token exposure tests",
        }))
        .send()
        .await
        .expect("team creation request should be sent");
    assert_eq!(
        200,
        team_response.status().as_u16(),
        "team creation should succeed"
    );
    let team: Team = team_response
        .json()
        .await
        .expect("team response should be JSON");

    let channel_response = app
        .api_client
        .post(format!("{}/api/v1/channels", app.address))
        .header("Authorization", format!("Bearer {}", creator_token))
        .json(&json!({
            "team_id": team.id,
            "name": "webhook-channel",
            "display_name": "Webhook Channel",
            "channel_type": "public",
        }))
        .send()
        .await
        .expect("channel creation request should be sent");
    assert_eq!(
        200,
        channel_response.status().as_u16(),
        "channel creation should succeed"
    );
    let channel: Value = channel_response
        .json()
        .await
        .expect("channel response should be JSON");
    let channel_id = Uuid::parse_str(
        channel["id"]
            .as_str()
            .expect("channel response should contain an id"),
    )
    .expect("channel id should be a UUID");

    register_user(app, "hookmember", "hookmember@example.com").await;
    let (member_token, member_user_id) = login_user(app, "hookmember@example.com").await;

    // Same route `api_team_autosubscription` uses; the creator is a team admin.
    let add_member_response = app
        .api_client
        .post(format!("{}/api/v1/teams/{}/members", app.address, team.id))
        .header("Authorization", format!("Bearer {}", creator_token))
        .json(&json!({
            "user_id": member_user_id,
            "role": "member",
        }))
        .send()
        .await
        .expect("add member request should be sent");
    assert_eq!(
        200,
        add_member_response.status().as_u16(),
        "adding the second user to the team should succeed"
    );

    WebhookFixture {
        team_id: team.id,
        channel_id,
        creator_token,
        member_token,
    }
}

/// Asserts the list response is a JSON array with no `token` key on any item,
/// and that the raw body never contains the credential value.
async fn fetch_list_expecting_no_token(
    app: &TestApp,
    url: &str,
    bearer: &str,
    token: &str,
    label: &str,
) -> Value {
    let response = app
        .api_client
        .get(url)
        .header("Authorization", format!("Bearer {}", bearer))
        .send()
        .await
        .unwrap_or_else(|err| panic!("{label}: list request failed: {err}"));
    assert_eq!(
        200,
        response.status().as_u16(),
        "{label}: list request should succeed, got {}",
        response.status()
    );

    let body_text = response
        .text()
        .await
        .unwrap_or_else(|err| panic!("{label}: list body should be readable: {err}"));
    assert!(
        !body_text.contains(token),
        "{label}: list response leaked the webhook token: {body_text}"
    );

    let list: Value = serde_json::from_str(&body_text)
        .unwrap_or_else(|err| panic!("{label}: list body should be JSON: {err}"));
    let items = list
        .as_array()
        .unwrap_or_else(|| panic!("{label}: list body should be a JSON array, got {list}"));
    assert!(
        !items.is_empty(),
        "{label}: list should contain the created webhook"
    );
    for item in items {
        assert!(
            item.get("token").is_none(),
            "{label}: list item must not expose the token: {item}"
        );
    }

    list
}

fn find_hook<'a>(list: &'a Value, webhook_id: &str, label: &str) -> &'a Value {
    list.as_array()
        .expect("list should be a JSON array")
        .iter()
        .find(|item| item["id"].as_str() == Some(webhook_id))
        .unwrap_or_else(|| panic!("{label}: expected webhook {webhook_id} in list: {list}"))
}

/// Strips the credential from a create response so it can be compared with the
/// token-free list projection.
fn projection_of(created: &Value) -> Value {
    let mut projection = created.clone();
    let object = projection
        .as_object_mut()
        .expect("create response should be a JSON object");
    assert!(
        object.remove("token").is_some(),
        "create response should contain the token"
    );
    projection
}

/// Pins the list projection to the create response minus `token`: a future
/// dropped or renamed field must fail here instead of silently vanishing from
/// v1 list responses.
fn assert_projection_matches(list: &Value, expected: &Value, webhook_id: &str, label: &str) {
    let item = find_hook(list, webhook_id, label);
    assert_eq!(
        item, expected,
        "{label}: list item should match the create response without the token"
    );
}

#[tokio::test]
async fn incoming_webhook_list_omits_token() {
    let app = spawn_app().await;
    let fixture = setup_team_with_member(&app).await;

    let create_response = app
        .api_client
        .post(format!(
            "{}/api/v1/hooks/incoming?team_id={}",
            app.address, fixture.team_id
        ))
        .header("Authorization", format!("Bearer {}", fixture.creator_token))
        .json(&json!({
            "channel_id": fixture.channel_id,
            "display_name": "Incoming deploy hook",
            "description": "Created to check list token exposure",
        }))
        .send()
        .await
        .expect("incoming webhook create request should be sent");
    assert_eq!(
        200,
        create_response.status().as_u16(),
        "incoming webhook creation should succeed"
    );
    let created: Value = create_response
        .json()
        .await
        .expect("incoming webhook create body should be JSON");
    let webhook_id = created["id"]
        .as_str()
        .expect("create response should contain the webhook id")
        .to_string();
    let token = created["token"]
        .as_str()
        .expect("create response should return the token to the creator")
        .to_string();
    assert!(!token.is_empty(), "created token should be non-empty");
    let expected = projection_of(&created);

    let list_url = format!(
        "{}/api/v1/hooks/incoming?team_id={}",
        app.address, fixture.team_id
    );

    let creator_list = fetch_list_expecting_no_token(
        &app,
        &list_url,
        &fixture.creator_token,
        &token,
        "creator list",
    )
    .await;
    assert_projection_matches(&creator_list, &expected, &webhook_id, "creator list");

    let member_list = fetch_list_expecting_no_token(
        &app,
        &list_url,
        &fixture.member_token,
        &token,
        "team member list",
    )
    .await;
    assert_projection_matches(&member_list, &expected, &webhook_id, "team member list");

    // The owner still receives the token from the item GET.
    let owner_get = app
        .api_client
        .get(format!(
            "{}/api/v1/hooks/incoming/{}",
            app.address, webhook_id
        ))
        .header("Authorization", format!("Bearer {}", fixture.creator_token))
        .send()
        .await
        .expect("owner GET request should be sent");
    assert_eq!(
        200,
        owner_get.status().as_u16(),
        "creator should still be able to read their own webhook"
    );
    let owner_body: Value = owner_get
        .json()
        .await
        .expect("owner GET body should be JSON");
    assert_eq!(
        owner_body["token"].as_str(),
        Some(token.as_str()),
        "owner GET should retain the token exception"
    );

    // Another plain team member is rejected by the item GET.
    let member_get = app
        .api_client
        .get(format!(
            "{}/api/v1/hooks/incoming/{}",
            app.address, webhook_id
        ))
        .header("Authorization", format!("Bearer {}", fixture.member_token))
        .send()
        .await
        .expect("team member GET request should be sent");
    assert_eq!(
        403,
        member_get.status().as_u16(),
        "a non-owner team member should not read the webhook item"
    );
}

#[tokio::test]
async fn outgoing_webhook_list_omits_token() {
    let app = spawn_app().await;
    let fixture = setup_team_with_member(&app).await;

    let create_response = app
        .api_client
        .post(format!(
            "{}/api/v1/hooks/outgoing?team_id={}",
            app.address, fixture.team_id
        ))
        .header("Authorization", format!("Bearer {}", fixture.creator_token))
        .json(&json!({
            "channel_id": fixture.channel_id,
            "display_name": "Outgoing deploy hook",
            "description": "Created to check list token exposure",
            "trigger_words": ["deploy"],
            "callback_urls": ["https://example.com/hook"],
        }))
        .send()
        .await
        .expect("outgoing webhook create request should be sent");
    assert_eq!(
        200,
        create_response.status().as_u16(),
        "outgoing webhook creation should succeed"
    );
    let created: Value = create_response
        .json()
        .await
        .expect("outgoing webhook create body should be JSON");
    let webhook_id = created["id"]
        .as_str()
        .expect("create response should contain the webhook id")
        .to_string();
    let token = created["token"]
        .as_str()
        .expect("create response should return the token to the creator")
        .to_string();
    assert!(!token.is_empty(), "created token should be non-empty");
    let expected = projection_of(&created);

    let list_url = format!(
        "{}/api/v1/hooks/outgoing?team_id={}",
        app.address, fixture.team_id
    );

    let creator_list = fetch_list_expecting_no_token(
        &app,
        &list_url,
        &fixture.creator_token,
        &token,
        "creator list",
    )
    .await;
    assert_projection_matches(&creator_list, &expected, &webhook_id, "creator list");

    let member_list = fetch_list_expecting_no_token(
        &app,
        &list_url,
        &fixture.member_token,
        &token,
        "team member list",
    )
    .await;
    assert_projection_matches(&member_list, &expected, &webhook_id, "team member list");

    // The owner still receives the token from the item GET.
    let owner_get = app
        .api_client
        .get(format!(
            "{}/api/v1/hooks/outgoing/{}",
            app.address, webhook_id
        ))
        .header("Authorization", format!("Bearer {}", fixture.creator_token))
        .send()
        .await
        .expect("owner GET request should be sent");
    assert_eq!(
        200,
        owner_get.status().as_u16(),
        "creator should still be able to read their own outgoing webhook"
    );
    let owner_body: Value = owner_get
        .json()
        .await
        .expect("owner GET body should be JSON");
    assert_eq!(
        owner_body["token"].as_str(),
        Some(token.as_str()),
        "owner GET should retain the token exception"
    );

    // Another plain team member is rejected by the item GET.
    let member_get = app
        .api_client
        .get(format!(
            "{}/api/v1/hooks/outgoing/{}",
            app.address, webhook_id
        ))
        .header("Authorization", format!("Bearer {}", fixture.member_token))
        .send()
        .await
        .expect("team member GET request should be sent");
    assert_eq!(
        403,
        member_get.status().as_u16(),
        "a non-owner team member should not read the outgoing webhook item"
    );
}
