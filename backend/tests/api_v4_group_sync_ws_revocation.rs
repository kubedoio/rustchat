#![allow(clippy::needless_borrows_for_generic_args)]
//! Live WebSocket revocation tests for group-sync cleanup (#555): committed
//! DB cleanup unsubscribes revoked channel/team scopes but keeps DMs alive.

use futures_util::StreamExt;
use reqwest::StatusCode;
use rustchat::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
use rustchat::realtime::{WsBroadcast, WsEnvelope};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::common::{spawn_app, TestApp, WsStream};

mod common;

const EVENT_TIMEOUT_MS: u64 = 5_000;
const ABSENCE_TIMEOUT_MS: u64 = 1_000;

struct Session {
    access: String,
    id: Uuid,
}

struct Fixture {
    app: TestApp,
    org_id: Uuid,
    admin: Session,
    member: Session,
}

async fn register_user(app: &TestApp, org_id: Uuid, prefix: &str, role: &str) -> Session {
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
            "display_name": username,
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register request should complete");
    assert_eq!(StatusCode::OK, response.status());

    let row_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("registered user should exist");
    if role != "member" {
        sqlx::query("UPDATE users SET role = $1 WHERE id = $2")
            .bind(role)
            .bind(row_id)
            .execute(&app.db_pool)
            .await
            .expect("user role update should succeed");
    }

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("login request should complete");
    assert_eq!(StatusCode::OK, login.status());
    let access = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("Token header should be ASCII")
        .to_string();

    Session { access, id: row_id }
}

fn bearer(session: &Session) -> String {
    format!("Bearer {}", session.access)
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Group Sync WS Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("organization insert should succeed");

    let admin = register_user(&app, org_id, "wsgsadmin", "system_admin").await;
    let member = register_user(&app, org_id, "wsgsmember", "member").await;

    Fixture {
        app,
        org_id,
        admin,
        member,
    }
}

async fn insert_team(f: &Fixture) -> Uuid {
    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, $3, $4, true)",
    )
    .bind(team_id)
    .bind(f.org_id)
    .bind(format!("team-{}", Uuid::new_v4().simple()))
    .bind("Group Sync WS Team")
    .execute(&f.app.db_pool)
    .await
    .expect("team insert should succeed");
    team_id
}

async fn insert_channel(f: &Fixture, team_id: Uuid, channel_type: &str) -> Uuid {
    let channel_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type) \
         VALUES ($1, $2, $3, $4, $5::channel_type)",
    )
    .bind(channel_id)
    .bind(team_id)
    .bind(format!("ch-{}", Uuid::new_v4().simple()))
    .bind("Group Sync WS Channel")
    .bind(channel_type)
    .execute(&f.app.db_pool)
    .await
    .expect("channel insert should succeed");
    channel_id
}

async fn insert_group_member_syncable(f: &Fixture, syncable_kind: &str, syncable_id: Uuid) -> Uuid {
    let group_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO groups (id, name, display_name, source, allow_reference, deleted_at) \
         VALUES ($1, $2, $3, 'ldap', true, NOW())",
    )
    .bind(group_id)
    .bind(format!("group-{}", Uuid::new_v4().simple()))
    .bind("Group Sync WS Group")
    .execute(&f.app.db_pool)
    .await
    .expect("group insert should succeed");

    sqlx::query("INSERT INTO group_members (group_id, user_id) VALUES ($1, $2)")
        .bind(group_id)
        .bind(f.member.id)
        .execute(&f.app.db_pool)
        .await
        .expect("group member insert should succeed");

    sqlx::query(
        "INSERT INTO group_syncables (group_id, syncable_type, syncable_id, auto_add, scheme_admin) \
         VALUES ($1, $2, $3, true, false)",
    )
    .bind(group_id)
    .bind(syncable_kind)
    .bind(syncable_id)
    .execute(&f.app.db_pool)
    .await
    .expect("group syncable insert should succeed");

    group_id
}

async fn restore_group_and_reconcile(f: &Fixture, group_id: Uuid) {
    let response = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/groups/{}/restore",
            f.app.address,
            encode_mm_id(group_id)
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("group restore request should complete");
    assert_eq!(StatusCode::OK, response.status());
}

async fn add_team_member(f: &Fixture, team_id: Uuid, subject_id: Uuid) {
    sqlx::query(
        "INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member') \
         ON CONFLICT (team_id, user_id) DO NOTHING",
    )
    .bind(team_id)
    .bind(subject_id)
    .execute(&f.app.db_pool)
    .await
    .expect("team member insert should succeed");
}

async fn add_channel_member(f: &Fixture, channel_id: Uuid, subject_id: Uuid) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role) VALUES ($1, $2, 'member') \
         ON CONFLICT (channel_id, user_id) DO NOTHING",
    )
    .bind(channel_id)
    .bind(subject_id)
    .execute(&f.app.db_pool)
    .await
    .expect("channel member insert should succeed");
}

async fn grant_team_and_channels(f: &Fixture, team_id: Uuid, channel_ids: &[Uuid]) {
    add_team_member(f, team_id, f.admin.id).await;
    for channel_id in channel_ids {
        add_channel_member(f, *channel_id, f.admin.id).await;
    }
}

async fn connect_member_ws(f: &Fixture) -> WsStream {
    let mut ws = f.app.connect_ws_v4(&f.member.access).await;
    f.app
        .wait_for_event(&mut ws, "hello", EVENT_TIMEOUT_MS)
        .await;
    ws
}

async fn post_message(f: &Fixture, channel_id: Uuid, message: &str) {
    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/posts", f.app.address))
        .header("Authorization", bearer(&f.admin))
        .json(&json!({
            "channel_id": channel_id.to_string(),
            "message": message,
        }))
        .send()
        .await
        .expect("post request should complete");
    assert_eq!(StatusCode::OK, response.status());
}

fn posted_message(data: &Value) -> String {
    let raw = data["post"]
        .as_str()
        .expect("posted event data.post should be a JSON string");
    let post: Value = serde_json::from_str(raw).expect("post data should parse as JSON");
    post["message"]
        .as_str()
        .expect("post should include a message")
        .to_string()
}

async fn broadcast_channel_marker(f: &Fixture, channel_id: Uuid, marker: &str) {
    let event = WsEnvelope {
        msg_type: "event".to_string(),
        event: "custom_group_sync_channel_probe".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: json!({ "marker": marker }),
        broadcast: Some(WsBroadcast {
            channel_id: Some(channel_id),
            team_id: None,
            user_id: None,
            exclude_user_id: None,
            user_ids: None,
        }),
    };
    f.app.state.ws_hub.broadcast(event).await;
}

async fn broadcast_team_marker(f: &Fixture, team_id: Uuid, marker: &str) {
    let event = WsEnvelope {
        msg_type: "event".to_string(),
        event: "custom_group_sync_team_probe".to_string(),
        seq: None,
        channel_id: None,
        data: json!({ "marker": marker }),
        broadcast: Some(WsBroadcast {
            channel_id: None,
            team_id: Some(team_id),
            user_id: None,
            exclude_user_id: None,
            user_ids: None,
        }),
    };
    f.app.state.ws_hub.broadcast(event).await;
}

async fn wait_for_possible_event(
    ws: &mut WsStream,
    expected_event: &str,
    timeout_ms: u64,
) -> Option<Value> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            return None;
        }
        let timeout_left = deadline.saturating_duration_since(now);
        let message = match tokio::time::timeout(timeout_left, ws.next()).await {
            Ok(Some(Ok(msg))) => msg,
            _ => return None,
        };
        if let tokio_tungstenite::tungstenite::Message::Text(text) = message {
            if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                if parsed["event"] == expected_event {
                    return Some(parsed["data"].clone());
                }
            }
        }
    }
}

async fn assert_no_channel_marker(f: &Fixture, ws: &mut WsStream, channel_id: Uuid, marker: &str) {
    broadcast_channel_marker(f, channel_id, marker).await;
    assert!(
        wait_for_possible_event(ws, "custom_group_sync_channel_probe", ABSENCE_TIMEOUT_MS)
            .await
            .is_none(),
        "revoked member must not receive channel events"
    );
}

async fn assert_team_marker(f: &Fixture, ws: &mut WsStream, team_id: Uuid, marker: &str) {
    broadcast_team_marker(f, team_id, marker).await;
    let data = f
        .app
        .wait_for_event(ws, "custom_group_sync_team_probe", EVENT_TIMEOUT_MS)
        .await;
    assert_eq!(data["marker"], marker);
}

async fn assert_no_team_marker(f: &Fixture, ws: &mut WsStream, team_id: Uuid, marker: &str) {
    broadcast_team_marker(f, team_id, marker).await;
    assert!(
        wait_for_possible_event(ws, "custom_group_sync_team_probe", ABSENCE_TIMEOUT_MS)
            .await
            .is_none(),
        "revoked member must not receive team events"
    );
}

async fn assert_post_received(f: &Fixture, ws: &mut WsStream, channel_id: Uuid, message: &str) {
    post_message(f, channel_id, message).await;
    let data = f.app.wait_for_event(ws, "posted", EVENT_TIMEOUT_MS).await;
    assert_eq!(posted_message(&data), message);
}
async fn assert_no_post_received(f: &Fixture, ws: &mut WsStream, channel_id: Uuid, message: &str) {
    post_message(f, channel_id, message).await;
    assert!(
        wait_for_possible_event(ws, "posted", ABSENCE_TIMEOUT_MS)
            .await
            .is_none(),
        "revoked member must not receive channel post events"
    );
}
#[tokio::test]
async fn unlink_team_syncable_revokes_live_ws_scopes_but_keeps_dm() {
    let f = spawn_fixture().await;
    let team_id = insert_team(&f).await;
    let public_channel = insert_channel(&f, team_id, "public").await;
    let private_channel = insert_channel(&f, team_id, "private").await;
    let dm_channel = insert_channel(&f, team_id, "direct").await;
    let group_id = insert_group_member_syncable(&f, "team", team_id).await;

    restore_group_and_reconcile(&f, group_id).await;
    grant_team_and_channels(&f, team_id, &[public_channel, private_channel, dm_channel]).await;
    add_channel_member(&f, public_channel, f.member.id).await;
    add_channel_member(&f, private_channel, f.member.id).await;
    add_channel_member(&f, dm_channel, f.member.id).await;

    let mut ws = connect_member_ws(&f).await;

    assert_post_received(&f, &mut ws, public_channel, "before-unlink-public").await;
    assert_post_received(&f, &mut ws, private_channel, "before-unlink-private").await;
    assert_team_marker(&f, &mut ws, team_id, "before-unlink-team").await;

    let unlink = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}/teams/{}/link",
            f.app.address,
            encode_mm_id(group_id),
            encode_mm_id(team_id)
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("unlink request should complete");
    assert_eq!(StatusCode::OK, unlink.status());

    assert_no_post_received(&f, &mut ws, public_channel, "after-unlink-public").await;
    assert_no_post_received(&f, &mut ws, private_channel, "after-unlink-private").await;
    assert_no_channel_marker(&f, &mut ws, public_channel, "after-unlink-channel").await;
    assert_no_team_marker(&f, &mut ws, team_id, "after-unlink-team").await;
    assert_post_received(&f, &mut ws, dm_channel, "after-unlink-dm").await;

    let _ = ws.close(None).await;
}

#[tokio::test]
async fn soft_delete_group_revokes_live_ws_scopes_but_keeps_dm() {
    let f = spawn_fixture().await;
    let team_id = insert_team(&f).await;
    let public_channel = insert_channel(&f, team_id, "public").await;
    let private_channel = insert_channel(&f, team_id, "private").await;
    let dm_channel = insert_channel(&f, team_id, "direct").await;
    let group_id = insert_group_member_syncable(&f, "team", team_id).await;

    restore_group_and_reconcile(&f, group_id).await;
    grant_team_and_channels(&f, team_id, &[public_channel, private_channel, dm_channel]).await;
    add_channel_member(&f, public_channel, f.member.id).await;
    add_channel_member(&f, private_channel, f.member.id).await;
    add_channel_member(&f, dm_channel, f.member.id).await;

    let mut ws = connect_member_ws(&f).await;

    assert_post_received(&f, &mut ws, public_channel, "before-delete-public").await;
    assert_post_received(&f, &mut ws, private_channel, "before-delete-private").await;
    assert_team_marker(&f, &mut ws, team_id, "before-delete-team").await;

    let delete = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}",
            f.app.address,
            encode_mm_id(group_id)
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("group delete request should complete");
    assert_eq!(StatusCode::OK, delete.status());

    assert_no_post_received(&f, &mut ws, public_channel, "after-delete-public").await;
    assert_no_post_received(&f, &mut ws, private_channel, "after-delete-private").await;
    assert_no_channel_marker(&f, &mut ws, public_channel, "after-delete-channel").await;
    assert_no_team_marker(&f, &mut ws, team_id, "after-delete-team").await;
    assert_post_received(&f, &mut ws, dm_channel, "after-delete-dm").await;

    let _ = ws.close(None).await;
}

#[tokio::test]
async fn hard_delete_channel_revokes_live_ws_scopes_but_keeps_dm() {
    let f = spawn_fixture().await;
    let team_id = insert_team(&f).await;
    let synced_channel = insert_channel(&f, team_id, "public").await;
    let other_public = insert_channel(&f, team_id, "public").await;
    let dm_channel = insert_channel(&f, team_id, "direct").await;
    let group_id = insert_group_member_syncable(&f, "channel", synced_channel).await;

    restore_group_and_reconcile(&f, group_id).await;
    grant_team_and_channels(&f, team_id, &[synced_channel, other_public, dm_channel]).await;
    add_channel_member(&f, other_public, f.member.id).await;
    add_channel_member(&f, dm_channel, f.member.id).await;

    let mut ws = connect_member_ws(&f).await;

    assert_post_received(&f, &mut ws, synced_channel, "before-purge-synced").await;
    assert_post_received(&f, &mut ws, other_public, "before-purge-other").await;
    assert_team_marker(&f, &mut ws, team_id, "before-purge-team").await;

    let delete = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v1/admin/channels/{}",
            f.app.address, synced_channel
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("admin channel delete request should complete");
    assert_eq!(StatusCode::OK, delete.status());

    assert_no_post_received(&f, &mut ws, other_public, "after-purge-other").await;
    assert_no_channel_marker(&f, &mut ws, synced_channel, "after-purge-deleted").await;
    assert_no_team_marker(&f, &mut ws, team_id, "after-purge-team").await;
    assert_post_received(&f, &mut ws, dm_channel, "after-purge-dm").await;

    let _ = ws.close(None).await;
}

async fn connect_ws_as(app: &TestApp, access: &str) -> WsStream {
    let mut ws = app.connect_ws_v4(access).await;
    app.wait_for_event(&mut ws, "hello", EVENT_TIMEOUT_MS).await;
    ws
}

fn decoded_received_group(data: &Value) -> Value {
    let raw = data["group"]
        .as_str()
        .expect("received_group data.group must be encoded JSON text");
    serde_json::from_str(raw).expect("received_group group payload must be valid JSON")
}

#[tokio::test]
async fn received_group_is_scoped_to_members_and_admins_and_deleted_groups_skip_members() {
    let f = spawn_fixture().await;
    let outsider = register_user(&f.app, f.org_id, "wsgsoutsider", "member").await;

    let mut member_ws = connect_member_ws(&f).await;
    let mut admin_ws = connect_ws_as(&f.app, &f.admin.access).await;
    let mut outsider_ws = connect_ws_as(&f.app, &outsider.access).await;

    let create = f
        .app
        .api_client
        .post(format!("{}/api/v4/groups", f.app.address))
        .header("Authorization", bearer(&f.admin))
        .json(&json!({
            "name": format!("e8-group-{}", Uuid::new_v4().simple()),
            "display_name": "E8 Scoped Group",
            "source": "custom",
            "allow_reference": true,
            "user_ids": [encode_mm_id(f.member.id)],
        }))
        .send()
        .await
        .expect("group create request should complete");
    assert_eq!(StatusCode::CREATED, create.status());
    let created: Value = create.json().await.expect("created group JSON");
    let group_id = parse_mm_or_uuid(created["id"].as_str().expect("encoded group id"))
        .expect("group id should decode");

    let member_data = f
        .app
        .wait_for_event(&mut member_ws, "received_group", EVENT_TIMEOUT_MS)
        .await;
    assert_eq!(
        encode_mm_id(group_id),
        decoded_received_group(&member_data)["id"]
    );
    let admin_data = f
        .app
        .wait_for_event(&mut admin_ws, "received_group", EVENT_TIMEOUT_MS)
        .await;
    assert_eq!(
        encode_mm_id(group_id),
        decoded_received_group(&admin_data)["id"]
    );
    assert!(
        wait_for_possible_event(&mut outsider_ws, "received_group", ABSENCE_TIMEOUT_MS)
            .await
            .is_none(),
        "connected non-member must not receive received_group"
    );

    let delete = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}",
            f.app.address,
            encode_mm_id(group_id)
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("group delete request should complete");
    assert_eq!(StatusCode::OK, delete.status());

    let deleted_data = f
        .app
        .wait_for_event(&mut admin_ws, "received_group", EVENT_TIMEOUT_MS)
        .await;
    let deleted_group = decoded_received_group(&deleted_data);
    assert_eq!(encode_mm_id(group_id), deleted_group["id"]);
    assert!(
        deleted_group["delete_at"].as_i64().unwrap_or(0) > 0,
        "deleted group event carries a non-zero delete_at"
    );
    assert!(
        wait_for_possible_event(&mut member_ws, "received_group", ABSENCE_TIMEOUT_MS)
            .await
            .is_none(),
        "deleted group fallback excludes former group members"
    );
    assert!(
        wait_for_possible_event(&mut outsider_ws, "received_group", ABSENCE_TIMEOUT_MS)
            .await
            .is_none(),
        "deleted group event must not leak to non-members"
    );

    let _ = member_ws.close(None).await;
    let _ = admin_ws.close(None).await;
    let _ = outsider_ws.close(None).await;
}
